//go:build !glendaguest

package guestfiles_test

import (
	"os"
	"testing"

	"glenda/tests/internal/fixture"
)

func TestChangeRoot(t *testing.T) {
	for _, arch := range fixture.Arches(t) {
		t.Run(arch, func(t *testing.T) {
			disk, err := os.ReadFile("../../target/alpine/" + arch + "/base.ext4")
			if os.IsNotExist(err) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				t.Skip("Alpine fixture unavailable")
			}
			if err != nil {
				t.Fatal(err)
			}
			s := setup(t, uint64(fixture.Machine(arch)), disk)
			change := func(op uint64, name string, status int64) {
				t.Helper()
				copy(s.buf, name)
				s.check(status, op, uint64(len(name)), 0, 0, 0)
			}
			s.path(3, 1, cwd, 0, "/")
			s.path(4, 1, cwd, 0, "/etc/apk")
			s.path(5, 1, cwd, 0, "/etc/passwd")
			s.path(6, 1, cwd, 0, "/bin/busybox")
			s.p[28] = 1000
			change(29, "/etc", -1)
			s.p[28] = 0
			change(29, "", -2)
			change(29, "/absent", -2)
			change(29, "/etc/passwd", -20)
			change(29, "/proc", -18)
			s.path(0, 8, cwd, 0, "/bin/busybox")
			change(29, "/etc", 0)
			s.path(0, 8, cwd, 0, "/passwd")
			s.path(0, 8, cwd, 0, "/../../passwd")
			s.path(-2, 8, cwd, 0, "/bin/busybox")
			s.path(-13, 8, cwd, 0, "etc/passwd")
			s.path(-13, 8, 3, 0, "etc/passwd")
			s.path(0, 8, 3, 0, "/passwd")
			s.check(-13, 24, 3, 0, 0, 0)
			s.check(-13, 6, 3, 128, 0, 0)
			s.check(-2, 13, 128, 0, 0, 0)
			s.check(-1, 27, 40, 1, 0, 0)
			s.check(0, 8, 6, 0x1000, 0, 0)
			s.check(-13, 8, 6, 1<<32|0x1000, 0, 0)
			s.check(0, 8, 5, 1<<32|0x1000, 0, 0)
			s.check(0, 24, 4, 0, 0, 0)
			s.check(5, 13, 128, 0, 0, 0)
			if string(s.buf[:5]) != "/apk\x00" {
				t.Fatal("cwd outside new root")
			}
			s.path(0, 8, 4, 0, "../../../passwd")
			s.check(0, 14, 2, 0, 0, 0)
			s.p[21] = 2
			s.check(0, 15, 0, 0, 0, 0)
			s.path(-2, 8, cwd, 0, "/etc/passwd")
			s.path(0, 8, cwd, 0, "/passwd")
			change(29, ".", 0)
			s.path(-2, 8, cwd, 0, "/passwd")
			s.check(0, 16, 0, 0, 0, 0)
			s.p[21] = 1
			s.path(0, 8, cwd, 0, "/passwd")
			change(12, "/", 0)
			s.check(2, 13, 128, 0, 0, 0)
			if string(s.buf[:2]) != "/\x00" {
				t.Fatal("root cwd")
			}
		})
	}
}
