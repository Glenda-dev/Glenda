//go:build glendaguest

// Run with go test -tags glendaguest ./tests/guestfiles. Exercise the Linux
// entry point with actual target register layouts, granting only checked
// copies to simulated user memory and serialized filesystem service calls.
package guestfiles_test

import (
	"encoding/binary"
	"os"
	"runtime"
	"testing"
	"unsafe"

	ext4 "glenda/services/fs/ext4/guest"
	vfs "glenda/services/fs/vfs/guest"
	linux "glenda/services/persona/linux/guest"
	files "glenda/services/unix/unix-files/guest"
	"glenda/tests/internal/fixture"
)

type harness struct {
	failCopy                int
	directoryResult         uint64
	linux, files, vfs, ext4 [512]uint64
	memory                  [65536]byte
	now                     uint64
	marks                   [8192]byte
	disk, loan              []byte
	t                       *testing.T
}

var system *harness

//go:linkname gate glenda_gate
func gate(g, h, op, a, b, c, d uint64) uint64 {
	s := system
	if h == 8 && g == 1 && op == 16 {
		return 0
	}
	if h == 0 && g == 1 {
		if op == 7 {
			s.now++
			return s.now
		}
		if op == 11 {
			return 0
		}
		if a == 0 || a >= 65536 || c > 65536-a || b >= 4<<20 || c > 4<<20-b {
			return ^uint64(13)
		}
		switch op {
		case 4:
			if s.failCopy > 0 {
				s.failCopy--
				if s.failCopy == 0 {
					return ^uint64(13)
				}
			}
			copy(s.memory[a:a+c], s.loan[b:b+c])
		case 5:
			copy(s.loan[b:b+c], s.memory[a:a+c])
		default:
			s.t.Fatal("unexpected core operation", op)
		}
		return 0
	}
	var src, dst *[512]uint64
	switch g {
	case 1:
		src = &s.linux
	case 2:
		src = &s.files
	case 3:
		src = &s.vfs
	default:
		s.t.Fatal("unexpected caller", g)
	}
	switch h {
	case 9:
		dst = &s.files
	case 4:
		dst = &s.vfs
	case 3:
		dst = &s.ext4
	default:
		s.t.Fatal("unexpected handle", h)
	}
	dst[4], dst[5], dst[6], dst[7] = a, b, c, d
	copy(dst[8:31], src[8:31])
	copy(dst[160:225], src[160:225])
	var ret uint64
	switch h {
	case 9:
		ret = files.Entry(op, uint64(uintptr(unsafe.Pointer(dst))))
		if op == 6 && s.directoryResult != 0 {
			ret = s.directoryResult
		}
	case 4:
		ret = vfs.Entry(op, uint64(uintptr(unsafe.Pointer(dst))))
	case 3:
		ret = ext4.CallWritable(op, dst, s.disk, s.loan, &s.marks)
	}
	copy(src[7:19], dst[7:19])
	return ret
}

// Independent Linux UAPI numbers for the asm-generic calls in this suite.
// Don't use the persona's decoder to construct its own test inputs.
var amd64FSNumbers = map[uint64]uint64{
	0: 206, 1: 207, 2: 209, 3: 210, 4: 208, 19: 290,
	5: 188, 8: 191, 10: 193, 11: 194, 16: 199, 23: 32,
	33: 259, 34: 258, 35: 263, 36: 266, 37: 265, 38: 264, 39: 166, 40: 165,
	43: 137, 44: 138, 45: 76, 46: 77, 48: 269, 52: 91, 53: 268, 54: 260,
	55: 93, 56: 257, 57: 3, 61: 217, 62: 8, 63: 0, 64: 1, 67: 17, 78: 267, 79: 262, 80: 5,
	88: 280, 147: 117, 149: 119, 159: 116, 276: 316, 285: 326, 291: 332, 439: 439,
}

func (s *harness) check(want int64, n uint64, args ...uint64) {
	s.t.Helper()
	r, nr := 32, 40
	if s.linux[1] == 243 {
		r, nr = 42, 49
	} else if s.linux[1] == 258 {
		r, nr = 36, 43
	}
	if s.linux[1] == 62 {
		raw, ok := amd64FSNumbers[n]
		if !ok {
			s.t.Fatalf("missing AMD64 number for syscall %d", n)
		}
		// RAX, RDI, RSI, RDX, R10, R8, R9 in the service-page trap frame.
		s.linux[32] = raw
		for i, slot := range [...]int{39, 38, 34, 42, 40, 41} {
			s.linux[slot] = 0
			if i < len(args) {
				s.linux[slot] = args[i]
			}
		}
	} else {
		s.linux[nr] = n
		clear(s.linux[r : r+6])
		copy(s.linux[r:r+6], args)
	}
	if ret := linux.Entry(2, uint64(uintptr(unsafe.Pointer(&s.linux)))); ret != 0 {
		s.t.Fatalf("unexpected action %d", ret)
	}
	if v := int64(s.linux[r]); v != want {
		s.t.Fatalf("syscall %d %v returned %d, want %d", n, args, v, want)
	}
}

func (s *harness) checkDirectory() {
	const cwd, path, out = 0xffffff9c, 4096, 32768
	copy(s.memory[path:], "/bin\x00")
	s.check(3, 56, cwd, path, 0)
	s.check(4, 23, 3)
	const high = 1 << 32
	s.check(-22, 61, 3, out, high)
	s.check(-22, 61, 3, out, high+23)
	s.check(-22, 61, 3+high, 0, 0)
	s.check(24, 61, 3+high, out, high+24)
	s.check(0, 62, 4, 0, 0)
	s.check(-22, 61, 3, out, 0)
	s.check(-22, 61, 3, out, 23)
	s.check(0, 62, 4, 0, 1)
	var before [32]byte
	copy(before[:], s.memory[out:])
	for _, result := range []uint64{1, 16, 25, 32, 288} {
		s.directoryResult = result
		s.check(-5, 61, 3, out, 24)
		s.check(0, 62, 4, 0, 1)
		if [32]byte(s.memory[out:out+32]) != before {
			s.t.Fatal("invalid directory record copied")
		}
	}
	s.directoryResult = 0
	s.check(24, 61, 4, out, 24)
	s.check(24, 61, 3, out+24, 24)
	var want [48]byte
	copy(want[:], s.memory[out:])
	first := binary.LittleEndian.Uint64(want[8:])
	second := binary.LittleEndian.Uint64(want[32:])
	if first == 0 || second <= first || string(want[19:21]) != ".\x00" || string(want[43:46]) != "..\x00" {
		s.t.Fatal("invalid directory entries")
	}
	s.check(0, 62, 3, 0, 0)
	s.check(-14, 61, 4, 65528, 4096)
	s.check(0, 62, 3, 0, 1)
	s.failCopy = 2
	clear(s.memory[out : out+48])
	s.check(24, 61, 3, out, 4096)
	s.check(int64(first), 62, 4, 0, 1)
	s.check(24, 61, 4, out+24, 24)
	s.check(int64(second), 62, 3, 0, 1)
	if [48]byte(s.memory[out:out+48]) != want {
		s.t.Fatal("lost entry after copyout fault")
	}
	s.check(0, 62, 4, 0, 0)
	clear(s.memory[out : out+48])
	s.check(48, 61, 3, out, 48)
	if [48]byte(s.memory[out:out+48]) != want {
		s.t.Fatal("packed entries differ from single reads")
	}
	s.check(int64(second), 62, 4, 0, 1)
	s.check(0, 57, 4)
	s.check(0, 57, 3)
	clear(s.memory[path : path+5])
}

func TestFSOps(t *testing.T) {
	for _, arch := range fixture.Arches(t) {
		t.Run(arch, func(t *testing.T) {
			disk, err := os.ReadFile("../../target/alpine/" + arch + "/base.ext4")
			if os.IsNotExist(err) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				t.Skip("Alpine fixture unavailable")
			}
			if err != nil {
				t.Fatal(err)
			}
			s := &harness{disk: disk, loan: make([]byte, 4<<20), t: t}
			system = s
			var pin runtime.Pinner
			pin.Pin(s)
			tmp := make([]byte, 16<<20)
			pin.Pin(&tmp[0])
			s.files[32], s.files[33] = uint64(uintptr(unsafe.Pointer(&tmp[0]))), uint64(len(tmp))
			pin.Pin(&s.loan[0])
			defer func() { files.Entry(16, uint64(uintptr(unsafe.Pointer(&s.files)))); system = nil; pin.Unpin() }()
			for i, p := range []*[512]uint64{&s.linux, &s.files, &s.vfs} {
				p[0], p[1], p[2], p[3] = uint64(i+1), uint64(fixture.Machine(arch)), uint64(uintptr(unsafe.Pointer(&s.loan[0]))), 4<<20
				p[19], p[21], p[22] = 1750000000, 1, 1
			}
			s.checkDirectory()
			const cwd = 0xffffff9c
			const file, dir, link, dest, alias, attr, value, out = 4096, 8192, 12288, 16384, 20480, 24576, 28672, 32768
			copy(s.memory[file:], "/tmp/glenda-dir/test")
			copy(s.memory[dir:], "/tmp/glenda-dir")
			copy(s.memory[link:], "/tmp/glenda-dir/sym")
			copy(s.memory[dest:], "/tmp/glenda-dir/dest")
			copy(s.memory[alias:], "/tmp/glenda-dir/hard")
			copy(s.memory[attr:], "user.color")
			copy(s.memory[value:], "blue")
			s.check(0, 34, cwd, dir, 0755)
			s.check(0, 33, cwd, file, 0100644, 0)
			s.check(3, 56, cwd, file, 2, 0)
			s.checkAIO()
			s.check(0, 46, 3, 37)
			s.check(0, 80, 3, out)
			u64 := func(i int) uint64 { return binary.LittleEndian.Uint64(s.memory[out+i:]) }
			modeOffset, linksShift := 16, 32
			if arch == "x86_64" {
				modeOffset, linksShift = 24, 0
			}
			if u64(48) != 37 || u64(modeOffset)&0xffff != 0100644 || u64(16)>>linksShift != 1 {
				t.Fatal("stat layout", u64(48), u64(modeOffset), u64(16)>>linksShift)
			}
			s.check(0, 45, file, 19)
			s.check(0, 53, cwd, file, 0700)
			s.check(0, 48, cwd, file, 1)
			s.check(0, 52, 3, 0640)
			s.check(-13, 439, cwd, file, 1, 0)
			s.check(0, 55, 3, 123, 321)
			s.check(0, 54, cwd, file, 456, 654, 0)
			s.check(0, 88, cwd, file, 0, 0)
			s.check(0, 291, cwd, file, 0, 0x7ff, out)
			if u64(40) != 19 || u64(16)>>32 != 456 || uint32(u64(24)) != 654 || u64(112) != 1750000000 {
				t.Fatal("statx layout")
			}
			if uint32(u64(0)) != 0x17ff || u64(136) != 1<<32 || u64(144) != 1 || u64(8) != 0 || u64(56) != 0x2000 {
				t.Fatal("statx file mount")
			}
			ino := u64(32)
			s.check(0, 291, 3, 0, 0x1000, 0x5109, out)
			if uint32(u64(0)) != 0x47ff || u64(32) != ino || u64(144) != 1<<32|1 {
				t.Fatal("statx fd unique mount")
			}
			s.check(0, 291, cwd, 0, 0x1000, 0x1000, out)
			if u64(8) != 0x2000 || u64(144) != 1 {
				t.Fatal("statx cwd mount root")
			}
			s.check(-9, 80, cwd, out)
			s.check(-9, 291, 99, 0, 0x1000, 0x5109, out)
			s.check(-22, 291, cwd, file, 0, 0x80000000, out)
			s.check(-22, 291, cwd, file, 0x6000, 0, out)
			s.check(-22, 291, cwd, file, 1<<33, 0x1000, out)
			s.check(-22, 79, cwd, file, out, 1<<33)
			s.check(0, 43, file, out)
			if u64(0) != 0xef53 || u64(8) != 4096 || u64(24) == 0 {
				t.Fatal("statfs")
			}
			s.check(0, 44, 3, out)
			s.check(0, 5, file, attr, value, 4, 1)
			s.check(4, 10, 3, attr, out, 64)
			if string(s.memory[out:out+4]) != "blue" {
				t.Fatal("xattr")
			}
			s.check(11, 11, file, out, 64)
			s.check(0, 16, 3, attr)
			s.check(-61, 8, file, attr, out, 64)
			s.check(0, 57, 3)
			s.check(0, 36, file, cwd, link)
			s.check(20, 78, cwd, link, out, 64)
			if string(s.memory[out:out+20]) != "/tmp/glenda-dir/test" {
				t.Fatal("target")
			}
			s.check(0, 79, cwd, link, out, 0x100)
			if u64(modeOffset)&0170000 != 0120000 {
				t.Fatal("nofollow")
			}
			s.check(0, 37, cwd, file, cwd, alias, 0)
			s.check(-17, 276, cwd, file, cwd, alias, 1)
			s.check(0, 38, cwd, file, cwd, dest)
			s.check(0, 35, cwd, dest, 0)
			s.check(0, 35, cwd, alias, 0)
			s.check(0, 35, cwd, link, 0)
			// Replace a held destination, then unlink the source while a
			// duplicated description and a separate open both refer to it.
			s.check(3, 56, cwd, file, 0x42, 0644)
			s.check(4, 56, cwd, dest, 0x42, 0644)
			s.check(4, 64, 4, value, 4)
			s.check(4, 64, 3, attr, 4)
			// Explicit offsets leave both shared file positions unchanged.
			clear(s.memory[out : out+16])
			s.memory[out+8] = 4
			s.check(4, 285, 3, out, 4, out+8, 4, 0)
			if u64(0) != 4 || u64(8) != 8 {
				t.Fatal("copy_file_range offsets", u64(0), u64(8))
			}
			s.check(4, 63, 4, out, 4)
			if string(s.memory[out:out+4]) != "user" {
				t.Fatal("copy_file_range data")
			}
			s.check(0, 276, cwd, file, cwd, dest, 0)
			s.check(0, 80, 4, out)
			if u64(16)>>linksShift != 0 {
				t.Fatal("replaced inode still linked")
			}
			s.check(4, 67, 4, out, 4, 0)
			if string(s.memory[out:out+4]) != "blue" {
				t.Fatal("replaced file contents")
			}
			s.check(5, 23, 3)
			s.check(6, 56, cwd, dest, 0, 0)
			s.check(0, 35, cwd, dest, 0)
			s.check(-2, 79, cwd, dest, out, 0)
			s.check(0, 57, 4)
			s.check(0, 57, 3)
			s.check(4, 67, 5, out, 4, 0)
			if string(s.memory[out:out+4]) != "user" {
				t.Fatal("unlinked file contents")
			}
			s.check(0, 57, 5)
			s.check(4, 63, 6, out, 4)
			s.check(0, 57, 6)
			if binary.LittleEndian.Uint32(disk[1024+232:]) != 0 {
				t.Fatal("orphan leak")
			}
			s.check(0, 35, cwd, dir, 0x200)
			s.check(-14, 79, cwd, 0x10000, out, 0)
			const root, live, hidden, tmpfs = 36864, 40960, 45056, 49152
			copy(s.memory[root:], "/")
			copy(s.memory[live:], "/run/alive")
			copy(s.memory[hidden:], "/tmp/glenda-dir/run/alive")
			copy(s.memory[tmpfs:], "tmpfs")
			s.check(-17, 34, cwd, root, 0755)
			s.check(0, 34, cwd, dir, 0700)
			s.check(3, 56, cwd, live, 0xc2, 0600)
			s.check(4, 64, 3, value, 4)
			s.check(0, 57, 3)
			s.check(-95, 40, root, dir, 0, 0x5000, 0)
			s.check(0, 40, root, dir, 0, 0xc0ed9000, 0)
			s.check(-2, 79, cwd, hidden, out, 0)
			s.check(3, 56, cwd, hidden, 0xc2, 0600)
			s.check(-16, 39, dir, 0)
			s.check(0, 57, 3)
			s.check(0, 35, cwd, hidden, 0)
			s.check(0, 39, dir, 0)
			s.check(0, 35, cwd, dir, 0x200)
			s.check(3, 56, cwd, live, 0, 0)
			s.check(4, 63, 3, out, 64)
			if string(s.memory[out:out+4]) != "blue" {
				t.Fatal("bind affected live /run")
			}
			s.check(0, 57, 3)
			s.check(0, 43, live, out)
			if u64(0) != 0x1021994 {
				t.Fatal("tmpfs magic", u64(0))
			}
			s.check(0, 35, cwd, live, 0)
			// Primary group 1000 cannot traverse this directory. Secondary
			// membership grants search, then owner bits still take precedence.
			const shadow = 53248
			copy(s.memory[shadow:], "/etc/shadow")
			s.check(0, 34, cwd, dir, 0750)
			s.check(0, 54, cwd, dir, 0, 442, 0)
			s.check(0, 33, cwd, file, 0100640, 0)
			s.check(0, 54, cwd, file, 0, 442, 0)
			s.check(0, 149, 0, 1000, 0)
			s.check(0, 147, 0, 1000, 0)
			s.check(-13, 79, cwd, file, out, 0)
			s.check(-13, 56, cwd, shadow, 0, 0)
			s.check(-1, 159, 0, 0)
			s.check(0, 147, 0, 0, 0)
			binary.LittleEndian.PutUint32(s.memory[out:], 442)
			binary.LittleEndian.PutUint32(s.memory[out+4:], 42)
			s.check(0, 159, 2, out)
			s.check(0, 147, 0, 1000, 0)
			s.check(0, 79, cwd, file, out, 0)
			s.check(3, 56, cwd, file, 0, 0)
			s.check(0, 57, 3)
			s.check(-13, 56, cwd, file, 1, 0)
			s.check(0, 48, cwd, file, 2)
			s.check(-13, 439, cwd, file, 2, 0x200)
			s.check(3, 56, cwd, shadow, 0, 0)
			s.check(0, 57, 3)
			s.check(0, 147, 0, 0, 0)
			s.check(0, 54, cwd, file, 1000, 442, 0)
			s.check(0, 53, cwd, file, 0040)
			s.check(0, 147, 0, 1000, 0)
			s.check(-13, 56, cwd, file, 0, 0)
			s.check(0, 147, 0, 0, 0)
			s.check(0, 159, 0, 0)
			s.check(0, 147, 0, 1000, 0)
			s.check(-13, 56, cwd, shadow, 0, 0)
			s.check(0, 147, 0, 0, 0)
			s.check(0, 149, 0, 0, 0)
			s.check(0, 35, cwd, file, 0)
			s.check(0, 35, cwd, dir, 0x200)
		})
	}
}
