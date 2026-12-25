//go:build !glendaguest

package guestfiles_test

import (
	"os"
	"runtime"
	"testing"
	"unsafe"

	storage "glenda/services/storage/storage/guest"
	"glenda/tests/internal/fixture"
)

// Report native service costs. Setup, image load and the initial creation
// and allocation of the overwrite target are outside the timed intervals.
// The host gateway does not include context switches, journal or device I/O.
func BenchmarkServices(b *testing.B) {
	for _, arch := range fixture.Arches(b) {
		b.Run(arch, func(b *testing.B) {
			disk, err := os.ReadFile("../../target/alpine/" + arch + "/base.ext4")
			if os.IsNotExist(err) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				b.Skip("Alpine fixture unavailable")
			}
			if err != nil {
				b.Fatal(err)
			}
			machine := uint64(fixture.Machine(arch))
			s := setup(b, machine, disk)
			s.path(3, 1, cwd, 0, "/bin/busybox")
			s.path(4, 1, cwd, 0, "/bin")
			s.path(5, 1, cwd, 0x42, "/tmp/file-benchmark")
			s.check(65536, 4, 5, 65536, 0, 0)
			s.check(6|7<<32, 20, 0, 0, 0, 0)
			b.Run("LookupSymlink", func(b *testing.B) {
				for b.Loop() {
					copy(s.buf, "/bin/sh")
					if s.call(8, cwd, 0, 7, 0) != 0 {
						b.Fatal("stat")
					}
				}
			})
			b.Run("Read64KiB", func(b *testing.B) {
				b.SetBytes(65536)
				var off uint64
				for b.Loop() {
					if s.call(18, 3, 65536, off, 0) != 65536 {
						b.Fatal("pread")
					}
					off = (off + 65536) % (512 << 10)
				}
			})
			b.Run("Overwrite64KiB", func(b *testing.B) {
				b.SetBytes(65536)
				for b.Loop() {
					if s.call(19, 5, 65536, 0, 0) != 65536 {
						b.Fatal("pwrite")
					}
				}
			})
			b.Run("Readdir", func(b *testing.B) {
				for b.Loop() {
					if s.call(6, 4, 4096, 0, 0) <= 0 {
						b.Fatal("getdents")
					}
					if s.call(5, 4, 0, 1, 0) >= 2048 {
						s.call(5, 4, 0, 0, 0)
					}
				}
			})
			b.Run("PipeRoundTrip4KiB", func(b *testing.B) {
				b.SetBytes(4096)
				for b.Loop() {
					if s.call(4, 7, 4096, 0, 0) != 4096 || s.call(3, 6, 4096, 0, 0) != 4096 {
						b.Fatal("pipe")
					}
				}
			})
			b.Run("DupSeekClose", func(b *testing.B) {
				for b.Loop() {
					if s.call(10, 3, 8, 0, 0) != 8 || s.call(5, 8, 0, 1, 0) != 0 || s.call(2, 8, 0, 0, 0) != 0 {
						b.Fatal("dup")
					}
				}
			})
			b.Run("CountedAdmission", func(b *testing.B) {
				var page [512]uint64
				var marks [8192]byte
				marks[0], marks[512] = 0x0e, 0x0f
				count := uint64(7)
				var pin runtime.Pinner
				pin.Pin(&page)
				pin.Pin(&count)
				pin.Pin(&disk[0])
				pin.Pin(&marks)
				defer pin.Unpin()
				page[0] = 1
				page[20] = uint64(uintptr(unsafe.Pointer(&marks)))
				page[26] = uint64(uintptr(unsafe.Pointer(&disk[0])))
				page[27] = uint64(len(disk))
				page[31] = uint64(uintptr(unsafe.Pointer(&count)))
				for b.Loop() {
					if storage.Entry(3, uint64(uintptr(unsafe.Pointer(&page)))) != 0 {
						b.Fatal("counted admission")
					}
				}
			})
			b.Run("DirtyAdmission", func(b *testing.B) {
				var marks [8192]byte
				marks[0], marks[512] = 0x0e, 0x0f
				for b.Loop() {
					if storage.Call(3, 1, disk, &marks) != 0 {
						b.Fatal("high-water check")
					}
				}
			})
		})
	}
}
