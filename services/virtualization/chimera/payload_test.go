package chimera

import (
	"bytes"
	"crypto/sha256"
	"glenda/services/virtualization/chimera/guest"
	"glenda/services/virtualization/chimera/khi"
	"os"
	"path/filepath"
	"runtime"
	"testing"
	"unsafe"
)

// Feed the same approved bytes and authenticated local roles through the
// ordinary provider and the allocation-free activation, then compare R.
func TestPayloadAgreement(t *testing.T) {
	dir := os.Getenv("GLENDA_KHP")
	if dir == "" {
		t.Skip("set GLENDA_KHP to KHI build output")
	}
	mem := make([]byte, 0x20001000)
	addr := func(b []byte) uint64 { return uint64(uintptr(unsafe.Pointer(&b[0]))) }
	delta := (-addr(mem)) & 4095
	ram := mem[delta : delta+0x20000000]
	roles := []Role{{1, 0, 65, 0x8800, 1}, {2, 0, 66, 0x3000, 2}, {3, 0, 67, 0x400, 3}, {4, 0, 68, 0x400, 4}, {6, 0, 69, 0x400, 5}, {7, 0, 0, 1, 6}}
	raw := make([]byte, 32*len(roles))
	for i, r := range roles {
		for j, v := range []uint64{uint64(r.Kind), r.Local, r.Rights, r.Generation} {
			little.PutUint64(raw[i*32+j*8:], v)
		}
	}
	for idx, name := range []string{"xnu.khp", "hosted.khp"} {
		b, err := os.ReadFile(filepath.Join(dir, name))
		if err != nil {
			t.Fatal(err)
		}
		approved := Approval{Backend: khi.Backend(idx + 2), CPUs: 1, CoreFeatures: 1<<10 | 1<<11, Length: uint64(len(b)), Digest: sha256.Sum256(b)}
		for j := range approved.Frames {
			off := 80 + j*32
			approved.Frames[j] = Range{little.Uint64(b[off:]), little.Uint64(b[off+24:])}
		}
		p, err := OpenPayload(b, approved)
		if err != nil {
			t.Fatal(err)
		}
		frame := [16]uint64{7, addr(ram), uint64(len(ram)), addr(b), uint64(len(b)), 0, uint64(idx + 1), 1, 24000000, 1, 1024, 0, addr(raw), 6}
		guest.Dispatch(frame[:])
		if frame[0] != 0 {
			t.Fatal(frame)
		}
		b[4096] ^= 1
		if _, err := OpenPayload(b, approved); err == nil {
			t.Fatal("changed executable")
		}
		gpa := frame[2] - 0x40000000
		block, err := khi.Decode(approved.Backend, frame[2], ram[gpa:gpa+frame[3]])
		if err != nil {
			t.Fatal(err)
		}
		var offset uint64
		for i, section := range approved.Frames {
			out := make([]byte, section.Bytes)
			if err := p.Load(i, out); err != nil {
				t.Fatal(err)
			}
			if idx == 1 && i == 1 {
				if err := p.Bind(out, block, roles); err != nil {
					t.Fatal(err)
				}
			}
			if !bytes.Equal(out, ram[offset:offset+section.Bytes]) {
				t.Fatal(name, i)
			}
			offset += section.Bytes
		}
		runtime.KeepAlive(b)
	}
	runtime.KeepAlive(raw)
	runtime.KeepAlive(mem)
}
