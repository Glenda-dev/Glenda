package guest

import (
	"bytes"
	"encoding/binary"
	"testing"
)

func deviceIO(t *testing.T, index int, offset, width uint64, write bool, val uint32) uint32 {
	t.Helper()
	p := [16]uint64{1, 0, 0xa000000 + uint64(index)*0x10000 + offset, width, uint64(val)}
	if write {
		p[0] = 2
	}
	Dispatch(p[:])
	if p[0] != 0 {
		t.Fatal(p)
	}
	return uint32(p[4])
}
func writeReg(t *testing.T, i int, o uint64, v uint32) { t.Helper(); deviceIO(t, i, o, 4, true, v) }
func reg(t *testing.T, i int, o uint64) uint32         { t.Helper(); return deviceIO(t, i, o, 4, false, 0) }

func configure(t *testing.T, index int, ram []byte) {
	t.Helper()
	machine = vm{ram: pointer(t, ram), cpus: 2, gate: 1, capacity: 32768}
	if reg(t, index, 0) != 0x74726976 || reg(t, index, 4) != 2 || reg(t, index, 8) != 3-uint32(index) {
		t.Fatal("bad MMIO identity")
	}
	writeReg(t, index, 0x70, 1)
	writeReg(t, index, 0x70, 3)
	for i := uint32(0); i < 2; i++ {
		writeReg(t, index, 0x14, i)
		writeReg(t, index, 0x24, i)
		writeReg(t, index, 0x20, reg(t, index, 0x10))
	}
	writeReg(t, index, 0x70, 11)
	for i := uint32(0); i < queueCount(index); i++ {
		base := ramBase + i*0x1000
		writeReg(t, index, 0x30, i)
		writeReg(t, index, 0x38, 8)
		writeReg(t, index, 0x80, base)
		writeReg(t, index, 0x90, base+128)
		writeReg(t, index, 0xa0, base+256)
		writeReg(t, index, 0x44, 1)
	}
	writeReg(t, index, 0x70, 15)
	if reg(t, index, 0x70) != 15 {
		t.Fatal("not ready")
	}
}
func descriptor(p []byte, off, n uint32, flags, next uint16) {
	binary.LittleEndian.PutUint64(p, uint64(ramBase+off))
	store32(p[8:], n)
	binary.LittleEndian.PutUint16(p[12:], flags)
	binary.LittleEndian.PutUint16(p[14:], next)
}

func TestConsoleIRQAndReset(t *testing.T) {
	ram := make([]byte, 65536)
	configure(t, console, ram)
	tx := ram[4096:]
	descriptor(tx, 0x4000, 5, 0, 0)
	copy(ram[0x4000:], "hello")
	tx[130] = 1
	descriptor(ram, 0x5000, 64, 2, 0)
	ram[130] = 1
	count := 0
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		count++
		if op == 2 && string(data(a, b)) == "hello" {
			return b
		}
		if op == 1 {
			return uint64(copy(data(a, b), "reply"))
		}
		t.Fatalf("gate %d %d", op, b)
		return 0
	}
	writeReg(t, console, 0x50, 1)
	writeReg(t, console, 0x50, 1)
	p := [16]uint64{3}
	Dispatch(p[:])
	if p[2] != 1 || count != 2 || string(ram[0x5000:0x5005]) != "reply" || le32(ram[264:]) != 5 || le16(tx[258:]) != 1 {
		t.Fatal(p, count)
	}
	writeReg(t, console, 0x64, 1)
	if reg(t, console, 0x60) != 0 {
		t.Fatal("irq")
	}
	writeReg(t, console, 0x70, 0)
	if reg(t, console, 0x70) != 0 || reg(t, console, 0x44) != 0 {
		t.Fatal("reset")
	}
}

func TestBlockReadWriteFlushAcrossPages(t *testing.T) {
	ram := make([]byte, 65536)
	disk := make([]byte, 32768)
	configure(t, block, ram)
	flushes := 0
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		switch op {
		case 3:
			copy(data(a, b), disk[c:c+b])
		case 4:
			copy(disk[c:c+b], data(a, b))
		case 5:
			flushes++
		default:
			t.Fatal(op)
		}
		return b
	}
	descriptor(ram, 0x2000, 16, 1, 1)
	descriptor(ram[16:], 0x3f00, 4096, 1, 2)
	descriptor(ram[32:], 0x6000, 1, 2, 0)
	payload := ram[0x3f00:0x4f00]
	for i := range payload {
		payload[i] = byte(i * 7)
	}
	ram[0x2000] = 1
	ram[0x2008] = 4
	ram[130] = 1
	writeReg(t, block, 0x50, 0)
	if !bytes.Equal(payload, disk[2048:6144]) || le32(ram[264:]) != 1 {
		t.Fatal("write")
	}
	clear(payload)
	ram[0x2000] = 0
	ram[28] = 3
	ram[130]++
	writeReg(t, block, 0x50, 0)
	if !bytes.Equal(payload, disk[2048:6144]) || le32(ram[272:]) != 4097 {
		t.Fatal("read")
	}
	ram[0x2008] = 64
	ram[130]++
	writeReg(t, block, 0x50, 0)
	if ram[0x6000] != 1 {
		t.Fatal("bad sector accepted")
	}
	ram[0x2000] = 4
	ram[14] = 2
	ram[130]++
	writeReg(t, block, 0x50, 0)
	if flushes != 1 || ram[0x6000] != 0 {
		t.Fatal("flush")
	}
	ram[14] = 0
	ram[130]++
	writeReg(t, block, 0x50, 0)
	if reg(t, block, 0x70)&needsReset == 0 || flushes != 1 {
		t.Fatal("descriptor cycle")
	}
}

func TestEthernetFramesAndHoleRefusal(t *testing.T) {
	ram := make([]byte, 65536)
	configure(t, network, ram)
	for i, v := range []byte{2, 0x47, 0x4c, 0, 0, 1} {
		if deviceIO(t, network, 0x100+uint64(i), 1, false, 0) != uint32(v) {
			t.Fatal("mac")
		}
	}
	tx := ram[4096:]
	descriptor(tx, 0x2000, 12, 1, 1)
	descriptor(tx[16:], 0x3000, 60, 0, 0)
	descriptor(ram, 0x4000, 2048, 2, 0)
	tx[130] = 1
	ram[130] = 1
	var packet [60]byte
	ram[0x3001] = 0x4c
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if op == 7 {
			return uint64(copy(packet[:], data(a, b)))
		}
		if op == 6 {
			return uint64(copy(data(a, b), packet[:]))
		}
		t.Fatal(op)
		return 0
	}
	writeReg(t, network, 0x50, 1)
	writeReg(t, network, 0x50, 0)
	if ram[0x400d] != 0x4c || le32(ram[264:]) != 72 {
		t.Fatal("ethernet")
	}
	if _, ok := machine.mmio(0x0a001000, 4, false, 0); ok {
		t.Fatal("hole")
	}
	if _, ok := machine.mmio(0x0a000003, 4, false, 0); ok {
		t.Fatal("misaligned")
	}
}
