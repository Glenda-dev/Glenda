package guestelf_test

import (
	"bytes"
	"encoding/binary"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"
	"unsafe"

	"glenda/services/persona/linux"
	"glenda/services/persona/linux/guest"
	"glenda/tests/internal/fixture"
)

func pin(p *runtime.Pinner, b []byte) uintptr {
	p.Pin(&b[0])
	return uintptr(unsafe.Pointer(&b[0]))
}

func plan(data []byte, m linux.Machine, bias uint64, r *guest.ELF) int64 {
	var p runtime.Pinner
	defer p.Unpin()
	return guest.PlanELF(pin(&p, data), uint64(len(data)), uint64(m), bias, r)
}

func TestAlpine(t *testing.T) {
	for _, arch := range fixture.Arches(t) {
		m := linux.Machine(fixture.Machine(arch))
		t.Run(arch, func(t *testing.T) {
			disk := filepath.Join("../../target/alpine", arch, "base.ext4")
			if _, err := os.Stat(disk); os.IsNotExist(err) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				t.Skip("Alpine fixture unavailable")
			}
			read := func(path string) []byte {
				t.Helper()
				b, err := exec.Command("debugfs", "-R", "cat "+path, disk).Output()
				if err != nil || len(b) == 0 {
					t.Fatalf("read %s: %v", path, err)
				}
				return b
			}
			interp := "/lib/ld-musl-" + arch + ".so.1"
			lib := read(interp)
			for _, path := range []string{"/bin/busybox", "/sbin/apk"} {
				data := read(path)
				var main, loader guest.ELF
				l := linux.Launch{Machine: m, MainBase: 0x40000000, InterpreterBase: 0x60000000, StackTop: linux.UserLimit,
					ExecName: path, Args: []string{"sh", "-c", "", "exit"}, Env: []string{"HOME=/", "TERM=vt100"},
					UID: 1, EUID: 2, GID: 3, EGID: 4, Secure: true, Random: [16]byte{1, 15: 255}, HWCap: 0x1234, HWCap2: 0x56}
				want, err := linux.Prepare(l, data, interp, lib)
				if err != nil {
					t.Fatal(path, err)
				}
				if plan(data, m, l.MainBase, &main) != 0 || plan(lib, m, l.InterpreterBase, &loader) != 0 {
					t.Fatal("plan", path)
				}
				if string(data[main.InterpOffset:main.InterpOffset+main.InterpLen]) != interp || loader.InterpLen != 0 {
					t.Fatal("interpreter", path)
				}
				checkImage(t, &main, &want.Program, data)
				checkImage(t, &loader, &want.Loader, lib)
				var p runtime.Pinner
				defer p.Unpin()
				blob := []byte("sh\x00-c\x00\x00exit\x00HOME=/\x00TERM=vt100\x00")
				cfg := guest.StackConfig{ExecName: pin(&p, []byte(path)), ExecLen: uint64(len(path)), Blob: pin(&p, blob), BlobLen: uint64(len(blob)), Argc: 4, Envc: 2, UID: 1, EUID: 2, GID: 3, EGID: 4, Secure: 1, Random: l.Random, HWCap: l.HWCap, HWCap2: l.HWCap2}
				stack := bytes.Repeat([]byte{0xcc}, len(want.Stack.Data))
				sp := guest.BuildStack(pin(&p, stack), uint64(len(stack)), l.StackTop, &main, &loader, &cfg)
				if uint64(sp) != want.SP || !bytes.Equal(stack, want.Stack.Data) {
					t.Fatalf("stack %s got %#x want %#x", path, sp, want.SP)
				}
				// Test the raw stack independently of the other builder.
				first := binary.LittleEndian.Uint64(stack[uint64(sp)-want.Stack.Address+8:])
				if first < want.Stack.Address || first+uint64(len(blob)) > l.StackTop ||
					!bytes.HasPrefix(stack[first-want.Stack.Address:], blob) {
					t.Fatal("process title area does not contain argv followed by envp")
				}
				for _, bad := range []string{"relative", "/../", "//", "/./", "/a\x00"} {
					mod := bytes.Clone(data)
					copy(mod[main.InterpOffset:], bad)
					if plan(mod, m, l.MainBase, &main) == 0 {
						t.Fatal("accepted", bad)
					}
				}
			}
		})
	}
}

func checkImage(t *testing.T, got *guest.ELF, want *linux.Image, data []byte) {
	t.Helper()
	if got.Entry != want.Entry || got.Base != want.Base || got.PHDR != want.PHDR || got.PHNum != want.PHNum || got.Count != uint64(len(want.Loads)) {
		t.Fatal("image headers")
	}
	total := uint64(0)
	for i, w := range want.Loads {
		s := got.Loads[i]
		size := (s.Vaddr%4096 + s.Memsz + 4095) &^ 4095
		total += size
		if s.Vaddr&^4095 != w.Address || s.Prot != uint64(w.Flags>>2|w.Flags&2|(w.Flags&1)<<2) || size != uint64(len(w.Data)) {
			t.Fatal("mapping", i)
		}
		contents := make([]byte, size)
		if s.Filesz != 0 {
			copy(contents, data[s.Offset&^4095:s.Offset+s.Filesz])
		}
		if !bytes.Equal(contents, w.Data) {
			t.Fatal("data", i)
		}
	}
	if total != got.MappedBytes {
		t.Fatal("budget")
	}
}

func TestStatic(t *testing.T) {
	b := make([]byte, 128)
	copy(b, "\x7fELF\x02\x01\x01")
	for i, v := range map[int]uint16{16: 2, 18: 183, 20: 1, 32: 64, 52: 64, 54: 56, 56: 1, 64: 1, 68: 5, 96: 128, 104: 4097, 112: 4096} {
		binary.LittleEndian.PutUint16(b[i:], v)
	}
	binary.LittleEndian.PutUint64(b[24:], 0x10078)
	binary.LittleEndian.PutUint64(b[80:], 0x10000)
	var image guest.ELF
	if plan(b, linux.ARM64, 0x40000000, &image) != 0 || image.Base != 0 || image.Entry != 0x10078 || image.MappedBytes != 8192 {
		t.Fatal("ET_EXEC")
	}
	var p runtime.Pinner
	defer p.Unpin()
	cfg := guest.StackConfig{ExecName: pin(&p, []byte("/x")), ExecLen: 2, Blob: pin(&p, []byte("x\x00")), BlobLen: 2, Argc: 1, Random: [16]byte{42}}
	scratch := pin(&p, make([]byte, 4096))
	stack := func(top uint64) int64 { return guest.BuildStack(scratch, 4096, top, &image, nil, &cfg) }
	if stack(linux.UserLimit) <= 0 || stack(0x13000) >= 0 {
		t.Fatal("stack placement")
	}
	cfg.BlobLen = 1
	if stack(linux.UserLimit) >= 0 {
		t.Fatal("missing NUL")
	}
	cfg.BlobLen = 2
	cfg.Argc = ^uint64(0)
	if stack(linux.UserLimit) >= 0 {
		t.Fatal("argc overflow")
	}
	if plan(b, linux.RV64, 0, &image) == 0 {
		t.Fatal("machine")
	}
	for i, v := range map[int]uint64{32: ^uint64(0), 68: 7, 72: ^uint64(0), 80: 0, 96: 129, 104: 127, 112: 3, 24: 0x10080} {
		mod := bytes.Clone(b)
		binary.LittleEndian.PutUint64(mod[i:], v)
		if plan(mod, linux.ARM64, 0, &image) == 0 {
			t.Fatal("accepted corruption", i)
		}
	}
}
