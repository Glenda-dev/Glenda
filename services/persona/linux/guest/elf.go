package guest

import "unsafe"

const (
	elfPage   = 4096
	elfLimit  = 1 << 38
	elfBudget = 512 << 20
)

// Segment describes the exact PT_LOAD range. For Filesz > 0 copy from
// Offset rounded down to a page through Offset+Filesz, zero all other
// mapped bytes. Vaddr includes the bias. Prot uses Linux PROT_* bits.
type Segment struct {
	Offset, Vaddr, Filesz, Memsz, Prot uint64
}

type ELF struct {
	Base, Entry, PHDR, PHNum uint64
	InterpOffset, InterpLen  uint64 // excludes the terminating NUL
	Count, MappedBytes       uint64
	Loads                    [16]Segment
}

type elfBuffer struct{ p unsafe.Pointer }

// Addresses are trusted, stable resident mappings supplied by the persona.
func elfAt(a uintptr) elfBuffer          { return *(*elfBuffer)(unsafe.Pointer(&a)) }
func (b elfBuffer) get(i uint64) byte    { return *(*byte)(unsafe.Add(b.p, i)) }
func (b elfBuffer) put(i uint64, v byte) { *(*byte)(unsafe.Add(b.p, i)) = v }
func (b elfBuffer) u16(i uint64) uint64  { return uint64(*(*uint16)(unsafe.Add(b.p, i))) }
func (b elfBuffer) u32(i uint64) uint64  { return uint64(*(*uint32)(unsafe.Add(b.p, i))) }
func (b elfBuffer) u64(i uint64) uint64  { return *(*uint64)(unsafe.Add(b.p, i)) }
func (b elfBuffer) word(i, v uint64)     { *(*uint64)(unsafe.Add(b.p, i)) = v }

// Like the host planner, require an absolute, clean, non-root path.
func (b elfBuffer) interpreter(off, n uint64) bool {
	if b.get(off) != '/' || b.get(off+n-1) != 0 {
		return false
	}
	start := off + 1
	for i := start; i < off+n; i++ {
		c := b.get(i)
		if c == 0 && i != off+n-1 {
			return false
		}
		if c == '/' || c == 0 {
			if i == start || b.get(start) == '.' && (i == start+1 || i == start+2 && b.get(start+1) == '.') {
				return false
			}
			start = i + 1
		}
	}
	return true
}

// PlanELF validates one immutable, 8-byte aligned little-endian file.
// Only consume result on success and use Loads[:Count]. No pointers into
// the file survive. Resolve the exact interpreter in the same target root.
func PlanELF(base uintptr, bytes, machine, bias uint64, result *ELF) int64 {
	return planPrefix(base, bytes, bytes, machine, bias, result)
}

// Only the file header, program headers, and PT_INTERP must be resident.
// All segment extents are validated against the separate full file length.
func planPrefix(base uintptr, prefix, bytes, machine, bias uint64, result *ELF) int64 {
	if base == 0 || base&7 != 0 || prefix > bytes || prefix > ^uint64(0)-uint64(base) || result == nil {
		return -14
	}
	b := elfAt(base)
	if prefix < 64 || b.u32(0) != 0x464c457f || b.u16(4) != 0x102 || b.get(6) != 1 || b.u32(20) != 1 || b.u16(52) != 64 || b.u16(54) != 56 || (machine != 62 && machine != 183 && machine != 243 && machine != 258) || b.u16(18) != machine {
		return -8
	}
	if b.u16(16) == 2 {
		bias = 0
	} else if b.u16(16) != 3 {
		return -8
	}
	off, count, entry := b.u64(32), b.u16(56), b.u64(24)
	if off < 64 || off&7 != 0 || off > prefix || count == 0 || count > 65536/56 || count*56 > prefix-off || bias >= elfLimit || bias%elfPage != 0 || entry >= elfLimit-bias || machine == 243 && entry%2 != 0 || (machine == 183 || machine == 258) && entry%4 != 0 {
		return -8
	}
	result.Base, result.Entry, result.PHNum = bias, bias+entry, count
	result.PHDR, result.InterpOffset, result.InterpLen, result.Count, result.MappedBytes = 0, 0, 0, 0, 0
	var declared, previous uint64
	var executable, hasPHDR bool
	var phdrSize, phdrAvailable uint64
	for h := off; h < off+count*56; h += 56 {
		flags, file, v := b.u32(h+4), b.u64(h+8), b.u64(h+16)
		n, mem, align := b.u64(h+32), b.u64(h+40), b.u64(h+48)
		switch b.u32(h) {
		case 0x6474e551: // PT_GNU_STACK
			if flags&1 != 0 {
				return -13
			}
		case 6:
			if hasPHDR || v >= elfLimit-bias || file != off || mem != n || n < count*56 || n > 65536 || n%56 != 0 || n > prefix-off {
				return -8
			}
			hasPHDR, declared = true, bias+v
			// LLD may reserve unused header slots. Only e_phnum entries
			// are live, and the entire declared span must be file-backed.
			for j := off + count*56; j < off+n; j++ {
				if b.get(j) != 0 {
					return -8
				}
			}
			phdrSize = n
		case 3:
			if result.InterpLen != 0 || n < 3 || n > elfPage || file > bytes || n > bytes-file || file+n <= prefix && !b.interpreter(file, n) {
				return -8
			}
			result.InterpOffset, result.InterpLen = file, n-1
		case 1:
			if file > bytes || n > bytes-file || n > mem || v >= elfLimit-bias || mem > elfLimit-bias-v || file%elfPage != v%elfPage || flags&^7 != 0 {
				return -8
			}
			if align > 1 && (align&(align-1) != 0 || ((file^v)|bias)&(align-1) != 0) {
				return -8
			}
			if flags&3 == 3 {
				return -13
			}
			if mem == 0 {
				continue
			}
			start := (bias + v) &^ (uint64(elfPage) - 1)
			end := (bias + v + mem + elfPage - 1) &^ (uint64(elfPage) - 1)
			if start < elfPage || start < previous || result.Count >= 16 {
				return -8
			}
			if end-start > elfBudget-result.MappedBytes {
				return -12
			}
			previous = end
			result.MappedBytes += end - start
			prot := flags>>2 | flags&2 | (flags&1)<<2
			result.Loads[result.Count] = Segment{file, bias + v, n, mem, prot}
			result.Count++
			if flags&1 != 0 && entry >= v && entry-v < n {
				executable = true
			}
			if flags&4 != 0 && file <= off && off+count*56 <= file+n {
				if result.PHDR != 0 {
					return -8
				}
				result.PHDR = bias + v + (off - file)
				phdrAvailable = file + n - off
			}
		}
	}
	if phdrSize > phdrAvailable || !executable || result.PHDR == 0 || hasPHDR && declared != result.PHDR {
		return -8
	}
	return 0
}
