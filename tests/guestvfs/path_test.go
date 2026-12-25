//go:build !glendaguest

package guestvfs_test

import (
	"os"
	"runtime"
	"strings"
	"testing"
	"unsafe"

	ext4 "glenda/services/fs/ext4/guest"
	vfs "glenda/services/fs/vfs/guest"
	"glenda/tests/internal/fixture"
)

type session struct {
	p   [512]uint64
	buf []byte
}

func open(t *testing.T) *session {
	s := &session{buf: make([]byte, 4<<20)}
	var pin runtime.Pinner
	pin.Pin(&s.p)
	pin.Pin(&s.buf[0])
	t.Cleanup(func() { vfs.HostGate = nil; pin.Unpin() })
	s.p[0] = 99
	s.p[2] = uint64(uintptr(unsafe.Pointer(&s.buf[0])))
	s.p[3] = uint64(len(s.buf))
	return s
}

func (s *session) request(op, dir, flags uint64, path string) int64 {
	s.p[4], s.p[5], s.p[6], s.p[7] = dir, flags, uint64(len(path)), 0
	copy(s.buf, path)
	return int64(vfs.Entry(op, uint64(uintptr(unsafe.Pointer(&s.p)))))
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
			s := open(t)
			var backend [512]uint64
			vfs.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
				if g != 99 || h != 3 {
					t.Fatal("unexpected grant")
				}
				backend[4], backend[5], backend[6], backend[7] = a, b, c, d
				copy(backend[8:19], s.p[8:19])
				ret := ext4.Call(op, &backend, disk, s.buf)
				copy(s.p[7:19], backend[7:19])
				return ret
			}
			if s.request(1, 0, 0, "") != 2 {
				t.Fatal("mount")
			}
			bin := s.request(2, 0, 0, "//bin/./")
			if bin <= 2 || s.p[9]&0xf000 != 0x4000 {
				t.Fatal("bin", bin)
			}
			link := s.request(2, uint64(bin), 1, "sh")
			if link <= 2 || s.p[9]&0xf000 != 0xa000 {
				t.Fatal("nofollow", link)
			}
			file := s.request(2, 0, 0, "/bin/busybox")
			if file <= 2 || s.request(2, uint64(bin), 0, "../bin//sh") != file || s.p[8] != uint64(file) {
				t.Fatal("link resolution", file)
			}
			size := s.p[10]
			if n := s.request(19, 0, 0, "/bin/sh"); n != int64(size) || string(s.buf[:4]) != "\x7fELF" {
				t.Fatal("load", n)
			}
			s.p[3] = 8192
			if n := s.request(19, 0, 0, "/bin/sh"); n != -27 {
				t.Fatal("oversize", n)
			}
			if n := s.request(18, 0, 0, "/bin/new"); n != bin || s.p[8] != uint64(bin) || string(s.buf[:s.p[18]]) != "new" {
				t.Fatal("parent", n)
			}
			if n := s.request(5, uint64(bin), 0, ""); n <= 0 || s.p[7] == 0 {
				t.Fatal("readdir", n)
			}
			if a := testing.AllocsPerRun(10, func() { s.request(2, 0, 0, "/bin/sh") }); a != 0 {
				t.Fatal("allocations", a)
			}
		})
	}
}

func TestWalk(t *testing.T) {
	s := open(t)
	target := "../d"
	vfs.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		id := a
		switch op {
		case 2:
			name := string(s.buf[:c])
			switch {
			case a == 2 && name == "d":
				id = 3
			case a == 3 && name == "..":
				id = 2
			case a == 3 && name == "link":
				id = 4
			case a == 3 && name == "file":
				id = 5
			default:
				return ^uint64(1)
			}
		case 3:
			return uint64(copy(s.buf, target))
		case 4:
		default:
			t.Fatal(op)
		}
		s.p[8], s.p[9] = id, 0040755
		if id == 4 {
			s.p[9], s.p[10] = 0120777, uint64(len(target))
		}
		if id == 5 {
			s.p[9] = 0100644
		}
		if op == 4 {
			return 0
		}
		return id
	}
	for _, tc := range []struct {
		op, dir, flags uint64
		path           string
		want           int64
	}{
		{2, 0, 0, "", -2}, {2, 3, 0, "/../../", 2}, {2, 3, 0, "link/file", 5},
		{2, 0, 1, "d/link/", 3}, {2, 0, 1, "d/link", 4}, {2, 0, 0, "d/file/", -20},
		{2, 0, 0, "d/file/..", -20}, {2, 0, 0, "d/\x00x", -22},
		{2, 0, 0, strings.Repeat("/", 4095), 2}, {2, 0, 0, strings.Repeat("/", 4096), -36},
		{2, 0, 0, strings.Repeat("d", 256), -36}, {2, 0, 0, strings.Repeat("d", 255), -2},
		{18, 3, 0, "link/x", 3}, {18, 3, 0, "..", -22}, {18, 0, 0, "/", -22},
		{2, 3, 0, strings.Repeat("link/", 40) + "file", 5},
		{2, 3, 0, strings.Repeat("link/", 41) + "file", -40},
	} {
		if got := s.request(tc.op, tc.dir, tc.flags, tc.path); got != tc.want {
			t.Errorf("%+v returned %d", tc, got)
		}
	}
	target = strings.Repeat("/", 4095)
	if got := s.request(2, 3, 0, "link/file"); got != -36 {
		t.Fatal("link expansion", got)
	}
}

func TestBackendABI(t *testing.T) {
	s := open(t)
	for op := uint64(3); op <= 17; op++ {
		s.p[4], s.p[5], s.p[6], s.p[7], s.p[11] = 13, 9, 16, 7, 1000
		vfs.HostGate = func(g, h, actual, a, b, c, d uint64) uint64 {
			if g != 99 || h != 3 || actual != op || a != 13 || b != 9 || c != 16 || d != 7 || s.p[11] != 1000 {
				t.Fatalf("op %d arguments changed", op)
			}
			s.p[7], s.p[18] = 23, 47
			return ^uint64(4)
		}
		n := vfs.Entry(op, uint64(uintptr(unsafe.Pointer(&s.p))))
		if int64(n) != -5 || s.p[7] != 23 || s.p[18] != 47 {
			t.Fatalf("op %d reply changed", op)
		}
	}
}
