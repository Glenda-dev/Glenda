//go:build linux && !glendaguest && (amd64 || arm64 || riscv64 || loong64)

package guest

import (
	"testing"
	"unsafe"
)

// A damaged pointer may still be inside the grant and point at a plausible
// journal. Even a valid inode CRC cannot replace the independent backup.
func TestRejectGeometryBeforeIO(t *testing.T) {
	old, fr, pc := HostGate, frozen, pendingClean
	defer func() { HostGate, frozen, pendingClean = old, fr, pc }()
	HostGate = func(g, h, op, a, b, c, e uint64) uint64 { t.Fatalf("unexpected IO op=%d at=%d", op, a); return ioError }
	for _, tc := range []string{"descriptor", "table", "inode", "super", "backup", "allocation", "out-of-range", "backup-super", "first-flex", "tail", "wrong-length", "wrong-ipg", "wrong-journal-type"} {
		t.Run(tc, func(t *testing.T) {
			d := mapVolume(t, blocks)
			prepareJournalHeader(t, d)
			var marks [blocks / 64]uint64
			d.marks = unsafe.Pointer(&marks[0])
			marks[1] = 1
			inode := d.table*block + 7*256
			setJournal := func(at uint32) {
				d.putLE(inode+60, at)
				d.putLE(super+288, at)
				crc := d.journalCRC(inode)
				d.putLE(inode+124, crc&65535)
				d.putLE(inode+128, 32|crc&0xffff0000)
			}
			switch tc {
			case "descriptor":
				d.put(block+30, d.byteAt(block+30)^1)
			case "table":
				d.putLE(block+8, uint32(d.table+1))
				d.putLE(block+28, d.descriptorCRC(0)<<16)
			case "inode":
				d.put(inode+124, d.byteAt(inode+124)^1)
			case "super":
				d.putLE(super+288, 7654)
			case "backup":
				d.copyBlock(7654*block, d.js)
				setJournal(7654)
				d.putLE(super+288, uint32(d.journal))
			case "allocation":
				d.put((d.table-3)*block+4, 0)
			case "out-of-range":
				setJournal(^uint32(0))
			case "backup-super":
				setJournal(32768)
			case "first-flex":
				setJournal(4120)
			case "tail":
				setJournal(blocks - logBlocks + 1)
			case "wrong-length":
				d.putLE(super+332, block)
			case "wrong-ipg":
				d.putLE(super+40, 8192)
			case "wrong-journal-type":
				d.put(super+253, 0)
			}
			d.needsRecovery(true)
			if rc := dispatch(1, d, volumeBytes); rc != unsupported && rc != corrupt {
				t.Fatalf("geometry accepted: %d", int64(rc))
			}
			if !frozen || marks[1] != 1 {
				t.Fatal("invalid volume was published")
			}
		})
	}
}
