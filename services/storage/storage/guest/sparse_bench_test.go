//go:build linux && !glendaguest && (amd64 || arm64 || riscv64 || loong64)

package guest

import (
	"fmt"
	"syscall"
	"testing"
	"unsafe"
)

func mapVolume(t testing.TB, blocks uint64) volume {
	data, err := syscall.Mmap(-1, 0, int(blocks*block), syscall.PROT_READ|syscall.PROT_WRITE, syscall.MAP_ANON|syscall.MAP_PRIVATE)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { syscall.Munmap(data) })
	d := volume{blocks: blocks, base: unsafe.Pointer(&data[0]), gate: 55, table: 37, journal: 32801}
	if blocks != 65536 {
		d.table = 1029
		d.journal = 1081344
	}
	d.js = d.journal * block
	return d
}

// Sparse resident benchmark, in-memory synchronous gate. No physical I/O.
// Only initialized fields required by the actual superblock checks are modeled.
func prepareJournalHeader(t testing.TB, d volume) {
	for off, val := range map[uint64]uint32{0: uint32(d.blocks / 4), 4: uint32(d.blocks), 24: 2, 32: 32768, 40: 8192, 56: 0x1ef53, 88: 256, 92: 0x3c, 96: 0x2c2, 100: 0x46b, 204: uint32(d.blocks/2048-1) << 16, 224: 8, 252: 64 << 16, 372: 1} {
		d.putLE(super+off, val)
	}
	if d.blocks == blocks {
		d.putLE(super, 65536)
		d.putLE(super+40, 32768)
	}
	d.put(super+253, 1)
	d.putLE(super+332, logBlocks*block)
	d.putLE(block+8, uint32(d.table))
	inode := d.table*block + 7*256
	for off, val := range map[uint64]uint32{0: 0x8180, 128: 32, 4: logBlocks * block, 32: 0x80000, 40: 0x1f30a, 44: 4, 56: logBlocks, 60: uint32(d.journal)} {
		d.putLE(inode+off, val)
	}
	prepareChecksum()
	for n := uint64(0); n < 60; n += 4 {
		d.putLE(super+268+n, d.le(inode+40+n))
	}
	crc := d.journalCRC(inode)
	d.putLE(inode+124, crc&65535)
	d.putLE(inode+128, 32|crc&0xffff0000)
	d.putLE(block+28, d.descriptorCRC(0)<<16)
	group := d.journal / 32768
	bitmap := (group&^1)*32768 + group%2
	if group < 2 {
		bitmap = d.table - 4 + group
	}
	g := block + group*64
	d.putLE(g, uint32(bitmap))
	d.putLE(g+28, d.descriptorCRC(group)<<16)
	for n := d.journal; n < d.journal+logBlocks; n++ {
		pos := bitmap*block + (n%32768)/8
		d.put(pos, d.byteAt(pos)|1<<(n%8))
	}
	d.header(d.js, 4, 0)
	d.putBE(d.js+12, block)
	d.putBE(d.js+16, logBlocks)
	d.putBE(d.js+20, 1)
	d.putBE(d.js+64, 1)
	d.needsRecovery(false)
	if rc := d.validate(); rc != 0 {
		t.Fatal(int64(rc))
	}
}

// BenchmarkAdmissionToFlush isolates bitmap and journal CPU costs. The
// emulated driver counts barriers and transfers without issuing disk I/O.
func BenchmarkAdmissionToFlush(b *testing.B) {
	for _, blocks := range []uint64{65536, 2097152} {
		for _, kind := range []string{"low", "high", "cluster", "scattered"} {
			b.Run(fmt.Sprintf("%dMiB/%s", blocks/256, kind), func(b *testing.B) {
				old, fr, pc := HostGate, frozen, pendingClean
				defer func() { HostGate, frozen, pendingClean = old, fr, pc }()
				frozen = false
				d := mapVolume(b, blocks)
				prepareJournalHeader(b, d)
				var count uint64
				d.count = &count
				bitmap := make([]uint64, blocks/64)
				d.marks = unsafe.Pointer(&bitmap[0])
				homes := []uint64{1024, 5000}
				switch kind {
				case "high":
					homes[1] = blocks - 1
				case "cluster":
					for j := uint64(512); j > 0; j-- {
						homes = append(homes, blocks-j)
					}
				case "scattered":
					for j := uint64(1); j <= 64; j++ {
						i := blocks*j/64 - 1
						if i > 5000 && (i < d.journal || i >= d.journal+logBlocks) {
							homes = append(homes, i)
						}
					}
				}
				var superCopy [block]byte
				d.needsRecovery(true)
				copy(superCopy[:], d.blockAt(0))
				d.needsRecovery(false)
				flushes, calls := 0, 0
				HostGate = func(g, h, op, a, n, c, e uint64) uint64 {
					calls++
					if op == 4 {
						copy(d.blockAt(0), superCopy[:])
					}
					if op == 6 {
						flushes++
					}
					return n
				}
				b.ReportAllocs()
				for b.Loop() {
					for _, home := range homes {
						bitmap[home/64] |= 1 << (home % 64)
					}
					count = uint64(len(homes))
					if rc := dispatch(4, d, blocks*block); rc != 0 {
						b.Fatal(int64(rc))
					}
				}
				if flushes != 5*b.N {
					b.Fatal("barrier mismatch")
				}
				b.ReportMetric(float64(calls)/float64(b.N), "calls/op")
			})
		}
	}
}
