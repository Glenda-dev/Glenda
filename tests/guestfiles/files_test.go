//go:build !glendaguest

package guestfiles_test

import (
	"bytes"
	"encoding/binary"
	"os"
	"runtime"
	"testing"
	"unsafe"

	ext4 "glenda/services/fs/ext4/guest"
	vfs "glenda/services/fs/vfs/guest"
	views "glenda/services/fs/views/guest"
	ipc "glenda/services/unix/communication/guest"
	files "glenda/services/unix/unix-files/guest"
	sockets "glenda/services/unix/unix-socket/guest"
	tty "glenda/services/unix/unix-terminal/guest"
	"glenda/tests/internal/fixture"
)

const cwd = ^uint64(99)

type session struct {
	p   [512]uint64
	buf []byte
	t   testing.TB
}

func (s *session) call(op, a, b, c, d uint64) int64 {
	s.p[4], s.p[5], s.p[6], s.p[7] = a, b, c, d
	return int64(files.Entry(op, uint64(uintptr(unsafe.Pointer(&s.p)))))
}
func (s *session) check(want int64, op, a, b, c, d uint64) {
	s.t.Helper()
	if got := s.call(op, a, b, c, d); got != want {
		s.t.Fatalf("op %d(%d,%d,%d,%d) returned %d, want %d", op, a, b, c, d, got, want)
	}
}
func (s *session) path(want int64, op, dir, flags uint64, name string) {
	s.t.Helper()
	copy(s.buf, name)
	s.check(want, op, dir, flags, uint64(len(name)), 0644)
}
func setup(t testing.TB, machine uint64, disk []byte) *session {
	s := &session{buf: make([]byte, 4<<20), t: t}
	var pin runtime.Pinner
	var tp, cp, vp, ep, view [512]uint64
	pin.Pin(&view)
	var marks [8192]byte
	pin.Pin(&s.p)
	pin.Pin(&vp)
	pin.Pin(&cp)
	pin.Pin(&tp)
	pin.Pin(&s.buf[0])
	s.p[0], s.p[1], s.p[2], s.p[3] = 8, machine, uint64(uintptr(unsafe.Pointer(&s.buf[0]))), uint64(len(s.buf))
	s.p[21], s.p[22], s.p[23] = 1, 123, 5
	vp = s.p
	cp = s.p
	vp[0] = 9
	tty.Reset()
	tty.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h != 7 {
			t.Fatal("wrong terminal gateway")
		}
		switch op {
		case 2:
			return ^uint64(10)
		case 3, 4:
			return b
		}
		t.Fatal("unexpected UART request", op)
		return ^uint64(21)
	}
	t.Cleanup(func() {
		s.call(16, 0, 0, 0, 0)
		tty.HostGate = nil
		files.HostGate = nil
		views.HostGate = nil
		vfs.HostGate = nil
		pin.Unpin()
	})
	views.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h == 0 && op == 20 && a == 12 {
			view[12], view[13] = 3, 65
			return [...]uint64{0, 1, 64}[b]
		}
		if h == 8 && op == 18 {
			if a != s.p[21] {
				return ^uint64(2)
			}
			copy(view[8:16], s.p[22:30])
			view[16] = 0
			return 1
		}
		return files.HostGate(g, h, op, a, b, c, d)
	}
	files.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if g != 8 {
			t.Fatal("wrong file gateway")
		}
		if h == 24 {
			view = s.p
			view[4], view[5], view[6], view[7] = a, b, c, d
			ret := views.Entry(op, uint64(uintptr(unsafe.Pointer(&view))))
			copy(s.p[7:19], view[7:19])
			return ret
		}
		if h == 8 {
			return ^uint64(2)
		}
		if h == 4 && disk == nil && op == 4 && a == 2 {
			s.p[8], s.p[9] = 2, 0040755
			return 0
		}
		if h == 11 {
			cp[4], cp[5], cp[6], cp[7] = a, b, c, d
			rc := ipc.Entry(op, uint64(uintptr(unsafe.Pointer(&cp))))
			copy(s.p[7:19], cp[7:19])
			return rc
		}
		if h == 0 && op == 10 && a == 0 && b == 4 {
			copy(s.buf, "test")
			return 4
		}
		if h == 10 {
			tp = s.p
			tp[4], tp[5], tp[6], tp[7] = a, b, c, d
			return tty.Entry(op, uint64(uintptr(unsafe.Pointer(&tp))))
		}
		if h != 4 {
			t.Fatal("unexpected handle", h)
		}
		vp[4], vp[5], vp[6], vp[7] = a, b, c, d
		copy(vp[8:19], s.p[8:19])
		copy(vp[26:31], s.p[26:31])
		copy(vp[160:225], s.p[160:225])
		ret := vfs.Entry(op, uint64(uintptr(unsafe.Pointer(&vp))))
		copy(s.p[7:19], vp[7:19])
		return ret
	}
	vfs.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if g != 9 || h != 3 {
			t.Fatal("unexpected VFS request")
		}
		ep[4], ep[5], ep[6], ep[7] = a, b, c, d
		copy(ep[8:19], vp[8:19])
		ep[19] = 1750000000
		ret := ext4.CallWritable(op, &ep, disk, s.buf, &marks)
		copy(vp[7:19], ep[7:19])
		return ret
	}
	return s
}
func TestVirtual(t *testing.T) {
	s := setup(t, 243, nil)
	s.check(1, 17, 2, 0, 0, 0)
	s.check(6, 4, 1, 6, 0, 0)
	s.check(0, 11, 0, 4, 0x800, 0)
	s.check(-11, 3, 0, 1, 0, 0)
	s.path(3, 1, cwd, 2, "/dev/null")
	s.check(0, 3, 3, 20, 0, 0)
	s.check(12, 4, 3, 12, 0, 0)
	s.path(4, 1, cwd, 0, "/dev/zero")
	s.check(32, 3, 4, 32, 0, 0)
	if !bytes.Equal(s.buf[:32], make([]byte, 32)) {
		t.Fatal("zero")
	}
	s.check(-9, 4, 4, 1, 0, 0)
	s.check(-14, 3, 4, 1<<30, 0, 0)
	copy(s.buf, "/bin/sh")
	s.check(0, 15, 7, 0, 0, 0)
	s.path(3, 9, cwd, 64, "/proc/self")
	if string(s.buf[:3]) != "123" {
		t.Fatal("pid")
	}
	s.path(7, 9, cwd, 64, "/proc/123/exe")
	if string(s.buf[:7]) != "/bin/sh" {
		t.Fatal("exe")
	}
	s.path(5, 1, cwd, 0, "/proc/self/status")
	n := s.call(3, 5, 512, 0, 0)
	if n <= 0 || !bytes.Contains(s.buf[:n], []byte("Pid:\t123\n")) {
		t.Fatal("status", n)
	}
	s.check(0, 3, 5, 512, 0, 0)
	// Changing the PID behind the slot must not retarget an open proc file.
	s.p[22]++
	s.check(-2, 18, 5, 512, 0, 0)
	s.p[22]--
	for i := 6; i < 128; i++ {
		s.check(int64(i), 10, 3, 0, 0, 0)
	}
	s.check(-24, 10, 3, 0, 0, 0)
	s.check(127, 10, 3, 127, 0, 1)
	if a := testing.AllocsPerRun(50, func() { s.call(3, 4, 4, 0, 0) }); a != 0 {
		t.Fatal("read allocated", a)
	}
}

func TestAlpine(t *testing.T) {
	for _, arch := range fixture.Arches(t) {
		t.Run(arch, func(t *testing.T) {
			disk, err := os.ReadFile("../../target/alpine/" + arch + "/base.ext4")
			if os.IsNotExist(err) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				t.Skip("Alpine fixture unavailable")
			}
			if err != nil {
				t.Fatal(err)
			}
			machine, dir, nofollow := uint64(fixture.Machine(arch)), uint64(0x10000), uint64(0x20000)
			if arch == "aarch64" {
				dir, nofollow = 0x4000, 0x8000
			}
			s := setup(t, machine, disk)
			s.p[28], s.p[29] = 1000, 1000
			s.path(-13, 1, cwd, 0, "/etc/shadow")
			s.path(-13, 1, cwd, 1, "/etc/passwd")
			s.path(-13, 1, cwd, 0x41, "/etc/no-create")
			s.p[160], s.p[161], s.p[162] = 1, 100, 42
			s.path(-13, 1, cwd, 0, "/etc/shadow")
			s.p[160] = 2
			s.path(3, 1, cwd, 0, "/etc/shadow")
			s.check(0, 2, 3, 0, 0, 0)
			s.p[160] = 0
			s.path(-13, 1, cwd, 0, "/etc/shadow")
			s.p[29] = 42
			s.path(3, 1, cwd, 0, "/etc/shadow")
			s.check(0, 2, 3, 0, 0, 0)
			s.p[28], s.p[29] = 0, 0
			s.path(3, 1, cwd, dir, "/bin")
			s.check(-22, 6, 3, 10, 0, 0)
			s.check(24, 6, 3, 64, 0, 0)
			if binary.LittleEndian.Uint16(s.buf[16:]) != 24 || s.buf[18] != 4 || s.buf[19] != '.' || s.buf[20] != 0 {
				t.Fatal("dirent")
			}
			s.path(-40, 1, 3, nofollow, "sh")
			s.path(4, 1, 3, 0x80000, "sh")
			s.path(0, 8, 3, 0x100, "sh")
			if s.p[9]&0170000 != 0120000 {
				t.Fatal("lstat")
			}
			s.path(12, 9, 3, 100, "sh")
			if string(s.buf[:12]) != "/bin/busybox" {
				t.Fatal("readlink")
			}
			s.check(2, 3, 4, 2, 0, 0)
			if string(s.buf[:2]) != "\x7fE" {
				t.Fatal("elf")
			}
			s.check(5, 10, 4, 0, 0, 0)
			s.check(0, 14, 2, 0, 0, 0)
			s.p[21] = 2
			s.check(0, 15, 0, 0, 0, 0)
			s.check(-9, 7, 4, 0, 0, 0)
			s.check(2, 3, 5, 2, 0, 0)
			if string(s.buf[:2]) != "LF" {
				t.Fatal("shared cursor")
			}
			s.check(0, 16, 0, 0, 0, 0)
			s.p[21] = 1
			s.check(4, 5, 4, 0, 1, 0)
			s.check(4, 18, 4, 4, 0, 0)
			s.check(4, 5, 5, 0, 1, 0)
			copy(s.buf, "/bin")
			s.check(0, 12, 4, 0, 0, 0)
			s.check(-34, 13, 4, 0, 0, 0)
			s.check(5, 13, 64, 0, 0, 0)
			if string(s.buf[:5]) != "/bin\x00" {
				t.Fatal("getcwd")
			}
			s.path(6, 1, cwd, 0, "sh")
			s.path(7, 1, cwd, 0xc2, "/tmp/glenda-file")
			s.path(-17, 1, cwd, 0xc2, "/tmp/glenda-file")
			copy(s.buf, "abc")
			s.check(3, 4, 7, 3, 0, 0)
			copy(s.buf, "z")
			s.check(1, 19, 7, 1, 1, 0)
			s.check(3, 5, 7, 0, 1, 0)
			s.check(0, 5, 7, 0, 0, 0)
			s.check(0, 11, 7, 4, 0x400, 0)
			copy(s.buf, "!")
			s.check(1, 4, 7, 1, 0, 0)
			s.check(4, 18, 7, 24, 0, 0)
			if string(s.buf[:4]) != "azc!" {
				t.Fatal("append", string(s.buf[:4]))
			}
			s.check(0, 3, 7, 20, 0, 0)
			// Per-write flags on a duplicate must preserve both the shared
			// description's O_APPEND bit and its implicit position.
			s.check(8, 10, 7, 0, 0, 0)
			copy(s.buf, "Q")
			s.check(1, 19, 8, 1, 0, 0x20)
			s.check(4, 5, 7, 0, 1, 0)
			copy(s.buf, "X")
			s.check(1, 19, 7, 1, 0, 0)
			s.check(4, 5, 8, 0, 1, 0)
			s.check(0, 11, 7, 4, 0, 0)
			copy(s.buf, "Y")
			s.check(1, 4, 8, 1, 0, 0x10)
			s.check(6, 5, 7, 0, 1, 0)
			copy(s.buf, "Z")
			s.check(1, 19, 7, 1, 1, 0)
			s.check(-22, 19, 7, 1, 0, 0x30)
			s.check(-22, 4, 7, 1, 0, 1)
			s.check(-22, 18, 7, 1, 0, 0x10)
			s.check(6, 18, 8, 24, 0, 0)
			if string(s.buf[:6]) != "QZc!XY" {
				t.Fatal("per-write append", string(s.buf[:6]))
			}
			s.check(0, 2, 8, 0, 0, 0)
			s.check(0, 2, 7, 0, 0, 0)
			s.path(7, 1, cwd, 0x201, "/tmp/glenda-file")
			s.check(0, 7, 7, 0, 0, 0)
			if s.p[10] != 0 {
				t.Fatal("truncate")
			}
		})
	}
}

func TestPipes(t *testing.T) {
	s := setup(t, 183, nil)
	s.check(-22, 20, 1, 0, 0, 0)
	s.check(3|4<<32, 20, 0x80800, 0, 0, 0)
	s.check(0x800, 11, 3, 3, 0, 0)
	s.check(1, 11, 3, 1, 0, 0)
	s.check(0, 21, 3, 5, 0, 0)
	s.check(4, 21, 4, 5, 0, 0)
	s.check(-11, 3, 3, 1, 0, 0)
	s.check(-9, 3, 4, 1, 0, 0)
	s.check(-29, 18, 3, 1, 0, 0)
	for i := range 9000 {
		s.buf[i] = byte(i)
	}
	s.check(8192, 4, 4, 9000, 0, 0)
	s.check(0, 21, 4, 4, 0, 0)
	s.check(1, 21, 3, 1, 0, 0)
	s.check(0, 22, 3, 0x541b, 4, 0)
	if binary.LittleEndian.Uint32(s.buf) != 8192 {
		t.Fatal("FIONREAD")
	}
	s.check(4000, 3, 3, 4000, 0, 0)
	s.check(-11, 4, 4, 4096, 0, 0)
	s.check(4000, 4, 4, 4000, 0, 0)
	s.check(8192, 3, 3, 8192, 0, 0)
	for i := range 8192 {
		if s.buf[i] != byte((4000+i)%8192) {
			t.Fatal("wrap", i)
		}
	}
	s.check(5, 10, 4, 0, 0, 0)
	s.check(0, 2, 4, 0, 0, 0)
	s.check(-11, 3, 3, 1, 0, 0)
	s.check(1, 4, 5, 1, 0, 0)
	s.check(0, 2, 5, 0, 0, 0)
	s.check(0x11, 21, 3, 1, 0, 0)
	s.check(1, 3, 3, 2, 0, 0)
	s.check(0, 3, 3, 1, 0, 0)
	s.check(0, 2, 3, 0, 0, 0)
	s.check(0x20, 21, 3, 1, 0, 0)
	s.check(3|4<<32, 20, 0, 0, 0, 0)
	s.check(0, 14, 2, 0, 0, 0)
	s.check(0, 2, 3, 0, 0, 0)
	s.check(1, 4, 4, 1, 0, 0)
	s.p[21] = 2
	s.check(1, 3, 3, 1, 0, 0)
	s.check(0, 16, 0, 0, 0, 0)
	s.p[21] = 1
	s.check(-32, 4, 4, 1, 0, 0)
	s.check(8, 21, 4, 0, 0, 0)
	s.check(0, 22, 0, 0x5413, 8, 0)
	s.check(4, 21, 1, 5, 0, 0)
	s.path(3, 1, cwd, 0, "/dev/urandom")
	s.check(4, 3, 3, 4, 0, 0)
	if string(s.buf[:4]) != "test" {
		t.Fatal("entropy gateway")
	}
}

func TestVirtualDirectories(t *testing.T) {
	s := setup(t, 183, nil)
	s.path(3, 1, cwd, 0x4000, "/proc")
	s.path(4, 1, 3, 0x4000, "self")
	s.path(5, 1, 4, 0, "../self//status")
	s.path(-20, 1, cwd, 0, "/dev/null/")
	s.path(-2, 1, 4, 0, "missing")
	s.check(24, 6, 4, 512, 0, 0)
	s.check(24, 6, 4, 512, 0, 0)
	s.check(24, 6, 4, 512, 0, 0)
	if string(s.buf[19:22]) != "exe" {
		t.Fatal("proc entries")
	}
	copy(s.buf, "/proc/self")
	s.check(0, 12, 10, 0, 0, 0)
	s.check(10, 13, 64, 0, 0, 0)
	if string(s.buf[:10]) != "/proc/123\x00" {
		t.Fatal("proc cwd")
	}
	s.path(6, 1, cwd, 0, "../../dev/null")
	s.check(0, 3, 6, 1, 0, 0)
}

func TestLocksAndEnvironment(t *testing.T) {
	s := setup(t, 243, nil)
	mem := make([]byte, 16<<20)
	var pin runtime.Pinner
	pin.Pin(&mem[0])
	t.Cleanup(pin.Unpin)
	s.p[32], s.p[33] = uint64(uintptr(unsafe.Pointer(&mem[0]))), uint64(len(mem))
	for _, env := range []string{"VAR=a\x00", "VAR=b\x00"} {
		copy(s.buf, "/bin/testtest\x00"+env)
		s.check(0, 15, 9, 5, uint64(len(env)), 0)
		s.path(3, 1, cwd, 0, "/proc/self/environ")
		s.check(int64(len(env)), 3, 3, 128, 0, 0)
		if string(s.buf[:len(env)]) != env {
			t.Fatal("exec environment")
		}
		s.check(0, 2, 3, 0, 0, 0)
	}
	s.path(3, 1, cwd, 0x42, "/run/rc.lock")
	s.path(4, 1, cwd, 2, "/run/rc.lock")
	s.check(0, 32, 3, 2, 0, 0)
	s.check(-11, 32, 4, 5, 0, 0)
	s.check(5, 10, 3, 0, 0, 0)
	s.check(0, 2, 3, 0, 0, 0)
	s.check(-11, 32, 4, 6, 0, 0)
	s.check(0, 14, 2, 0, 0, 0)
	s.check(0, 2, 5, 0, 0, 0)
	s.check(-11, 32, 4, 6, 0, 0)
	s.p[21], s.p[22] = 2, 124
	s.check(0, 2, 5, 0, 0, 0)
	s.check(0, 32, 4, 6, 0, 0)
	region := func(kind, start, size uint64) {
		clear(s.buf[:32])
		binary.LittleEndian.PutUint64(s.buf, kind)
		binary.LittleEndian.PutUint64(s.buf[8:], start)
		binary.LittleEndian.PutUint64(s.buf[16:], size)
	}
	region(1, 10, 50)
	s.check(0, 33, 4, 6, 0, 0)
	region(2, 20, 20)
	s.check(0, 33, 4, 6, 0, 0)
	s.p[21], s.p[22] = 1, 123
	region(0, 0, 0)
	s.check(0, 33, 4, 5, 0, 0)
	if binary.LittleEndian.Uint64(s.buf[24:]) != 124 || binary.LittleEndian.Uint64(s.buf[16:]) != 10 {
		t.Fatal("conflict details")
	}
	region(1, 20, 20)
	s.check(0, 33, 4, 6, 0, 0)
	region(1, 39, 2)
	s.check(-11, 33, 4, 7, 0, 0)
	s.p[21] = 2
	s.check(0, 16, 0, 0, 0, 0)
	s.p[21] = 1
	s.check(0, 33, 4, 7, 0, 0)
	s.check(0, 2, 4, 0, 0, 0)
}

func TestReportsMountsAndPTY(t *testing.T) {
	s := setup(t, 243, nil)
	mem := make([]byte, 16<<20)
	var pin runtime.Pinner
	pin.Pin(&mem[0])
	t.Cleanup(pin.Unpin)
	s.p[32], s.p[33] = uint64(uintptr(unsafe.Pointer(&mem[0]))), uint64(len(mem))
	prev := files.HostGate
	files.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		switch {
		case h == 0 && op == 20:
			switch a {
			case 0:
				return 128 << 20
			case 1:
				return 64 << 20
			case 4:
				return 1
			case 5:
				return 256 << 20
			}
		case h == 0 && op == 7:
			return 12345678900
		case h == 13 && op == 14:
			if a == 0 {
				return 1
			}
			if a != 14 {
				t.Fatalf("unexpected network key %d", a)
			}
			snapshot := [18]uint64{0x563412005452, 0x0a00020f, 24, 0x0a000202, 0x0a000203, 33, 66, 0x0a000202, 0x020202000a52, 4, 7, 1500, 1, 1234, 5678, 432, 8, 12}
			for j, v := range snapshot {
				binary.LittleEndian.PutUint64(s.buf[j*8:], v)
			}
			return 144
		}
		return prev(g, h, op, a, b, c, d)
	}
	read := func(path, part string) {
		t.Helper()
		s.path(3, 1, cwd, 0, path)
		n := s.call(3, 3, 8192, 0, 0)
		if n <= 0 || !bytes.Contains(s.buf[:n], []byte(part)) {
			t.Fatalf("%s wanted %q, got %d bytes", path, part, n)
		}
		s.check(0, 2, 3, 0, 0, 0)
	}
	read("/proc/uptime", "12.34")
	read("/proc/meminfo", "65536 kB")
	read("/proc/cpuinfo", "riscv64")
	read("/proc/cpuinfo", "processor\t: 64")
	read("/sys/devices/system/cpu/online", "0-1,64\n")
	read("/proc/self/mountinfo", " /run rw - tmpfs")
	read("/proc/mounts", "/dev/vda / ext4")
	read("/proc/self/stat", "123 (")
	read("/proc/filesystems", "devtmpfs")
	read("/proc/net/dev", "1234 33 0 4 0 0 0 0 5678 66 0 8")
	read("/sys/class/net/eth0/statistics/rx_bytes", "1234")
	read("/sys/class/net/lo/statistics/tx_bytes", "432")
	read("/proc/net/route", "0202000A")
	read("/proc/net/arp", "10.0.2.2")
	read("/sys/class/net/eth0/address", "52:54:00:12:34:56")
	read("/sys/class/net/eth0/statistics/tx_packets", "66")
	read("/sys/block/vda/size", "524288")
	s.path(3, 1, cwd, 0x42, "/run/file")
	s.path(9, 9, cwd, 128, "/proc/self/fd/3")
	if string(s.buf[:9]) != "/run/file" {
		t.Fatal("fd target")
	}
	copy(s.buf, "/run")
	s.check(-16, 27, 39, 4, 0, 0)
	s.check(0, 2, 3, 0, 0, 0)
	s.p[28] = 123
	s.check(-1, 27, 39, 4, 0, 0)
	s.p[28] = 0
	s.check(0, 27, 39, 4, 0, 0)
	copy(s.buf, "/runtmpfs")
	s.check(0, 27, 40, 4, 5, 1)
	s.path(-2, 1, cwd, 0, "/run/file")
	s.path(-30, 1, cwd, 0x42, "/run/new")
	read("/proc/self/mountinfo", " /run ro - tmpfs")
	copy(s.buf, "/runtmpfs")
	s.check(0, 27, 40, 4, 5, 32)
	s.path(3, 1, cwd, 2, "/dev/ptmx")
	s.check(0, 22, 3, 0x80045430, 4, 0)
	if binary.LittleEndian.Uint32(s.buf) != 0 {
		t.Fatal("pty number")
	}
	clear(s.buf[:4])
	s.check(0, 22, 3, 0x40045431, 4, 0)
	s.path(4, 1, cwd, 2, "/dev/pts/0")
	copy(s.buf, "line\n")
	s.check(5, 4, 3, 5, 0, 0)
	s.check(5, 3, 4, 64, 0, 0)
	if string(s.buf[:5]) != "line\n" {
		t.Fatal("pty input")
	}
	s.check(0, 2, 3, 0, 0, 0)
	s.check(0, 2, 4, 0, 0, 0)
}

func TestSocketAndDeviceMetadata(t *testing.T) {
	s := setup(t, 183, nil)
	var sp [512]uint64
	var pin runtime.Pinner
	pin.Pin(&sp)
	t.Cleanup(pin.Unpin)
	prev := files.HostGate
	files.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h != 13 {
			return prev(g, h, op, a, b, c, d)
		}
		sp = s.p
		sp[4], sp[5], sp[6], sp[7] = a, b, c, d
		return sockets.Entry(op, uint64(uintptr(unsafe.Pointer(&sp))))
	}
	s.path(-2, 8, cwd, 0, "/dev/log")
	id := files.HostGate(8, 13, 1, 1, 2, 0, 0)
	if int64(id) < 0 {
		t.Fatal("socket", int64(id))
	}
	s.check(3, 30, id, 0, 0, 0)
	s.check(int64(id), 31, 3, 0, 0, 0)
	copy(s.buf, "/dev/log")
	if files.HostGate(8, 13, 3, id, 8, 0, 0) != 0 {
		t.Fatal("bind")
	}
	s.path(0, 8, cwd, 0, "/dev/log")
	if s.p[9]&0170000 != 0140000 {
		t.Fatal("socket type")
	}
	node := s.p[8]
	s.p[9] = 0600
	s.check(0, 53, node, 1, 0, 0)
	s.path(0, 8, cwd, 0, "/dev/log")
	if s.p[9] != 0140600 {
		t.Fatal("socket mode")
	}
	binary.LittleEndian.PutUint32(s.buf, 1)
	s.check(0, 22, 3, 0x5421, 4, 0)
	s.check(0x802, 11, 3, 3, 0, 0)
	parent := s.call(23, cwd, uint64(copy(s.buf, "/dev/log")), 0, 0)
	if parent < 0 {
		t.Fatal("parent", parent)
	}
	s.check(0, 49, uint64(parent), 0, 3, 0)
	s.path(-2, 8, cwd, 0, "/dev/log")
	s.check(0, 2, 3, 0, 0, 0)
	s.path(0, 8, cwd, 0, "/dev/ttyS0")
	s.p[11], s.p[12], s.p[9] = 1000, 5, 0620
	s.check(0, 53, s.p[8], 7, 0, 0)
	s.p[28], s.p[29] = 1001, 1001
	s.path(-13, 1, cwd, 2, "/dev/ttyS0")
	s.p[28] = 1000
	s.path(3, 1, cwd, 2, "/dev/ttyS0")
	s.check(0, 2, 3, 0, 0, 0)
	s.p[28] = 0
	s.path(0, 8, cwd, 0, "/dev/ttyS0")
	s.p[11], s.p[12] = 0, 0
	s.check(0, 53, s.p[8], 6, 0, 0)
}
