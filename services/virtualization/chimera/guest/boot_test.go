package guest

import (
	"bytes"
	"encoding/binary"
	"os/exec"
	"runtime"
	"testing"
	"unsafe"
)

// Dispatch models a carrier handoff by value. Keep the backing buffer
// outside the movable Go stack for the whole test, including callbacks.
func pointer(t *testing.T, p []byte) uint64 {
	var pin runtime.Pinner
	pin.Pin(&p[0])
	t.Cleanup(pin.Unpin)
	return uint64(uintptr(unsafe.Pointer(&p[0])))
}

func TestLinuxEntryAndInitrdLength(t *testing.T) {
	mem := make([]byte, ramBytes+4096)
	ram := (pointer(t, mem) + 4095) &^ uint64(4095)
	img, initrd := make([]byte, 64), make([]byte, 512)
	binary.LittleEndian.PutUint64(img[8:], 0x80000)
	binary.LittleEndian.PutUint64(img[16:], 8192)
	binary.LittleEndian.PutUint64(img[24:], 10)
	copy(img[56:], "ARM\x64")
	copy(initrd, "070701")
	args := [16]uint64{0, ram, ramBytes, pointer(t, img), 64, pointer(t, initrd), 512, 2, 24000000, 1, 8192, 0}
	for _, off := range []int{8, 16, 24, 56} {
		img[off] ^= 1
		p := args
		if off == 16 {
			img[off+7] = 255
		}
		Dispatch(p[:])
		if p[0] == 0 {
			t.Fatal("bad header", off)
		}
		img[off] ^= 1
		if off == 16 {
			img[off+7] = 0
		}
	}
	Dispatch(args[:])
	if args[0] != 0 || args[1] != ramBase+0x80000 || args[2] != dtbBase {
		t.Fatal(args)
	}
	if !bytes.Equal(machine.mem(args[1], 64), img) || !bytes.Equal(machine.mem(initBase, 512), initrd) {
		t.Fatal("payload")
	}
	tree := machine.mem(dtbBase, args[3])
	if int(binary.BigEndian.Uint32(tree[4:])) != len(tree) || !bytes.Contains(tree, []byte{0, 0, 0, 0, 0x50, 0, 2, 0}) {
		t.Fatal("initrd-end")
	}
	runtime.KeepAlive(img)
	runtime.KeepAlive(initrd)
	runtime.KeepAlive(mem)
	machine = vm{}
}

func TestTreeDecompilesForAllTopologies(t *testing.T) {
	if _, err := exec.LookPath("dtc"); err != nil {
		t.Skip("dtc not installed")
	}
	for cpus := uint32(1); cpus <= 8; cpus++ {
		buf := make([]byte, 8192)
		n := buildTree(buf, cpus, 513)
		cmd := exec.Command("dtc", "-I", "dtb", "-O", "dts", "-")
		cmd.Stdin = bytes.NewReader(buf[:n])
		out, err := cmd.CombinedOutput()
		if err != nil || bytes.Contains(out, []byte("Warning")) || bytes.Count(out, []byte("cpu@")) != int(cpus) || bytes.Count(out, []byte("virtio_mmio@")) != 3 || !bytes.Contains(out, []byte("linux,initrd-end = <0x00 0x50000201>")) {
			t.Fatalf("%v\n%s", err, out)
		}
	}
}
