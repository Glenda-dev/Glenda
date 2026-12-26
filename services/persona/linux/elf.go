// Package linux prepares Linux user images and decodes claimed Linux traps.
// All addresses are guest virtual addresses.
package linux

import (
	"encoding/binary"
	"errors"
	"path"
	"strings"
)

type Machine uint16

const (
	AMD64         Machine = 62
	ARM64         Machine = 183
	RV64          Machine = 243
	LA64          Machine = 258
	Page                  = 4096
	UserLimit             = 1 << 38 // Common low user range, including Sv39.
	stackBytes            = 2 << 20
	maxImageBytes         = 512 << 20
)

var (
	ErrELF         = errors.New("invalid ELF64 header or program table")
	ErrMachine     = errors.New("incompatible machine")
	ErrLayout      = errors.New("invalid user mapping")
	ErrWX          = errors.New("writable executable mapping")
	ErrInterpreter = errors.New("invalid or missing ELF interpreter")
	ErrStack       = errors.New("invalid or oversized Linux startup data")
	le             = binary.LittleEndian
)

// Launch contains trusted target configuration and already copied user strings.
// Supply fresh random bytes, real CPU masks and page-aligned placement hints.
// MainBase is ignored for ET_EXEC. StackTop is exclusive.
type Launch struct {
	Machine                             Machine
	MainBase, InterpreterBase, StackTop uint64
	ExecName                            string
	Args, Env                           []string
	UID, EUID, GID, EGID                uint32
	Secure                              bool
	Random                              [16]byte
	HWCap, HWCap2                       uint64
}

type Permission uint32

const (
	Execute Permission = 1
	Write   Permission = 2
	Read    Permission = 4
)

// Mapping owns its page-aligned guest extent, including the zero-filled tail.
type Mapping struct {
	Address uint64
	Flags   Permission
	Data    []byte
}

type Image struct {
	Base, Entry, PHDR, PHNum uint64
	Interpreter              string
	Loads                    []Mapping
}

type Plan struct {
	Program, Loader Image
	Stack           Mapping
	PC, SP          uint64
}

// Prepare consumes immutable snapshots for the duration of the call. Resolve
// PT_INTERP in the same authorized root and pass its exact path and contents.
// An absent interpreter requires an empty path and nil contents. No guest
// mappings are published here. On success the caller owns all returned pages.
func Prepare(l Launch, program []byte, interpreterPath string, interpreter []byte) (*Plan, error) {
	p := new(Plan)
	if l.StackTop > UserLimit || l.StackTop < stackBytes+2*Page || l.StackTop%Page != 0 {
		return nil, ErrLayout
	}
	budget := uint64(maxImageBytes)
	var err error
	p.Program, err = parse(program, l.Machine, l.MainBase, loadProgram, &budget)
	if err != nil {
		return nil, err
	}
	p.PC = p.Program.Entry
	if p.Program.Interpreter != interpreterPath || (interpreterPath == "") != (interpreter == nil) {
		return nil, ErrInterpreter
	}
	if interpreterPath != "" {
		p.Loader, err = parse(interpreter, l.Machine, l.InterpreterBase, loadInterpreter, &budget)
		if err != nil {
			return nil, errors.Join(ErrInterpreter, err)
		}
		p.PC = p.Loader.Entry
	}
	for _, group := range [][]Mapping{p.Program.Loads, p.Loader.Loads} {
		for _, m := range group {
			if overlaps(m.Address, uint64(len(m.Data)), l.StackTop-stackBytes-Page, stackBytes+Page) {
				return nil, ErrLayout
			}
		}
	}
	for _, a := range p.Program.Loads {
		for _, b := range p.Loader.Loads {
			if overlaps(a.Address, uint64(len(a.Data)), b.Address, uint64(len(b.Data))) {
				return nil, ErrLayout
			}
		}
	}
	if err = p.stack(l); err != nil {
		return nil, err
	}
	return p, nil
}

func overlaps(a, n, b, m uint64) bool { return a < b+m && b < a+n }

// Interpreter validates the main image before the caller resolves its loader.
// No path is resolved against the host.
func Interpreter(program []byte, machine Machine, base uint64) (string, error) {
	budget := uint64(maxImageBytes)
	im, err := parse(program, machine, base, probeProgram, &budget)
	if err != nil {
		return "", err
	}
	return im.Interpreter, nil
}

type parseMode uint8

const (
	probeProgram parseMode = iota
	loadProgram
	loadInterpreter
)

// Decode only bounded program headers. Section and debug metadata are never
// needed to execute an ELF image and may be missing or attacker-controlled.
func parse(data []byte, machine Machine, base uint64, mode parseMode, budget *uint64) (Image, error) {
	var im Image
	if len(data) < 64 || string(data[:7]) != "\x7fELF\x02\x01\x01" || le.Uint32(data[20:]) != 1 || le.Uint16(data[52:]) != 64 || le.Uint16(data[54:]) != 56 {
		return im, ErrELF
	}
	if (machine != AMD64 && machine != ARM64 && machine != RV64 && machine != LA64) || Machine(le.Uint16(data[18:])) != machine {
		return im, ErrMachine
	}
	switch le.Uint16(data[16:]) {
	case 2:
		base = 0
	case 3:
	default:
		return im, ErrELF
	}
	off := le.Uint64(data[32:])
	count := uint64(le.Uint16(data[56:]))
	size := uint64(len(data))
	if off < 64 || off%8 != 0 || off > size || count == 0 || count > 65536/56 || count*56 > size-off {
		return im, ErrELF
	}
	entry := le.Uint64(data[24:])
	if base >= UserLimit || base%Page != 0 || entry >= UserLimit-base || machine == RV64 && entry%2 != 0 || (machine == ARM64 || machine == LA64) && entry%4 != 0 {
		return im, ErrLayout
	}
	im.Base, im.Entry, im.PHNum = base, base+entry, count
	var executable, hasPHDR bool
	var phdrSize, phdrAvailable uint64
	var declared, previousEnd uint64
	for i := uint64(0); i < count; i++ {
		h := data[off+i*56:]
		flags := Permission(le.Uint32(h[4:]))
		file, v := le.Uint64(h[8:]), le.Uint64(h[16:])
		n, mem, align := le.Uint64(h[32:]), le.Uint64(h[40:]), le.Uint64(h[48:])
		switch le.Uint32(h) {
		case 0x6474e551: // PT_GNU_STACK
			if flags&Execute != 0 {
				return im, ErrWX
			}
		case 6: // PT_PHDR
			if hasPHDR || v >= UserLimit-base || file != off || mem != n || n < count*56 || n > 65536 || n%56 != 0 || n > size-off {
				return im, ErrELF
			}
			declared, hasPHDR = base+v, true
			// LLD may reserve unused header slots. Only e_phnum entries
			// are live, and the entire declared span must be file-backed.
			for j := off + count*56; j < off+n; j++ {
				if data[j] != 0 {
					return im, ErrELF
				}
			}
			phdrSize = n
		case 3: // PT_INTERP
			if mode == loadInterpreter || im.Interpreter != "" || n < 3 || n > Page || file > size || n > size-file || data[file+n-1] != 0 {
				return im, ErrInterpreter
			}
			name := string(data[file : file+n-1])
			if !path.IsAbs(name) || path.Clean(name) != name || strings.IndexByte(name, 0) >= 0 {
				return im, ErrInterpreter
			}
			im.Interpreter = name
		case 1: // PT_LOAD
			if file > size || n > size-file || n > mem || v >= UserLimit-base || mem > UserLimit-base-v || file%Page != v%Page || flags&^7 != 0 {
				return im, ErrLayout
			}
			if align > 1 && (align&(align-1) != 0 || file%align != (base+v)%align || base%align != 0) {
				return im, ErrLayout
			}
			if flags&(Write|Execute) == Write|Execute {
				return im, ErrWX
			}
			if mem == 0 {
				continue
			}
			start := (base + v) &^ (uint64(Page) - 1)
			end := (base + v + mem + Page - 1) &^ (uint64(Page) - 1)
			if start < Page || start < previousEnd || end-start > *budget {
				return im, ErrLayout
			}
			previousEnd = end
			*budget -= end - start
			if mode != probeProgram {
				pages := make([]byte, end-start)
				if n > 0 {
					copy(pages, data[file-file%Page:file+n])
				}
				im.Loads = append(im.Loads, Mapping{start, flags, pages})
			}
			if flags&Execute != 0 && entry >= v && entry-v < n {
				executable = true
			}
			if flags&Read != 0 && file <= off && off+count*56 <= file+n {
				if im.PHDR != 0 {
					return im, ErrELF
				}
				im.PHDR = base + v + (off - file)
				phdrAvailable = file + n - off
			}
		}
	}
	if phdrSize > phdrAvailable || !executable || im.PHDR == 0 || hasPHDR && declared != im.PHDR {
		return im, ErrLayout
	}
	return im, nil
}
