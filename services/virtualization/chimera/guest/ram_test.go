package guest

import (
	"bytes"
	"testing"
)

func TestStoppedRAMViaProvider(t *testing.T) {
	mem := make([]byte, 65536)
	configure(t, console, mem)
	machine.indirect, machine.ram = true, 0
	old := HostGate
	defer func() { HostGate = old }()
	tx := mem[4096:]
	descriptor(tx, 0x3ff8, 4096, 0, 0)
	tx[130] = 1
	for i := 0; i < 4096; i++ {
		mem[0x3ff8+i] = byte(i)
	}
	reads, writes, deliveries := 0, 0, 0
	HostGate = func(g, h, op, a, n, c, d uint64) uint64 {
		buf := HostBuffer(a, n)
		if buf == nil || g != 1 || h|d != 0 {
			t.Fatal("invalid buffer")
		}
		if op == 2 {
			if !bytes.Equal(buf, mem[0x3ff8:0x4ff8]) {
				t.Fatal("payload")
			}
			deliveries++
			return n
		}
		if n == 0 || n > 992 || n > 4096-c%4096 || c < ramBase || c+n > ramBase+65536 {
			t.Fatal(c, n)
		}
		pos := c - ramBase
		switch op {
		case 8:
			copy(buf, mem[pos:pos+n])
			reads++
		case 9:
			copy(mem[pos:pos+n], buf)
			writes++
		default:
			t.Fatal(op)
		}
		return n
	}
	writeReg(t, console, 0x50, 1)
	if deliveries != 1 || reads < 8 || writes != 2 || le16(tx[258:]) != 1 {
		t.Fatal(deliveries, reads, writes)
	}
	calls := 0
	HostGate = func(g, h, op, a, n, c, d uint64) uint64 { calls++; return n - 1 }
	for range 2 {
		p := [16]uint64{2, 0, 0xa000050, 4, 1}
		Dispatch(p[:])
		if p[0] == 0 {
			t.Fatal("short transfer accepted")
		}
	}
	if calls != 1 || !machine.fault {
		t.Fatal("transfer replay")
	}
}
