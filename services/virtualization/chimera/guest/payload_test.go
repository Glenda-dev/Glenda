package guest

import (
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

func TestPayload(t *testing.T) {
	mem := make([]byte, ramBytes+4096)
	ram := (pointer(t, mem) + 4095) &^ uint64(4095)
	roles := make([]byte, 6*32)
	for i, k := range []uint64{1, 2, 3, 4, 6, 7} {
		local := k
		if k == 7 {
			local = 0
		}
		words(roles[i*32:], k, local, []uint64{0, 0x8800, 0x3000, 1024, 1024, 1024, 1024, 1}[k], 1)
	}
	for i, name := range []string{"xnu.khp", "hosted.khp"} {
		mode := uint64(i + 1)
		base, features := uint64(ramBase), uint64(2048)
		if mode == 2 {
			base, features = hostedBase, 1024
		}
		b := make([]byte, 16385)
		words(b, 0x13150484b, 183|(mode+1)<<16|12<<32, uint64(len(b)), 0)
		if mode == 2 {
			words(b[32:], 65536, 4096, 4096, 4096)
			store64(b[64:], 1024)
		}
		store64(b[72:], features)
		words(b[80:], base, 4096, 4096, 4096)
		words(b[112:], base+4096, 8192, 4096, 8192)
		words(b[144:], base+12288, 16384, 1, 8192)
		if dir := os.Getenv("GLENDA_KHP"); dir != "" {
			var err error
			if b, err = os.ReadFile(filepath.Join(dir, name)); err != nil {
				t.Fatal(err)
			}
		}
		args := [16]uint64{7, ram, ramBytes, pointer(t, b), uint64(len(b)), 0, mode, 1, 24000000, 1, 32768, 0, pointer(t, roles), 6}
		for _, pos := range []int{0, 8, 10, 16, 24, 32, 72, 80, 88, 104, 120, 152, 175, 176} {
			b[pos] ^= 1
			bad := args
			Dispatch(bad[:])
			if bad[0] == 0 {
				t.Fatalf("accepted modified field %d", pos)
			}
			b[pos] ^= 1
		}
		if mode == 2 {
			bad := args
			bad[13] = 0
			Dispatch(bad[:])
			if bad[0] == 0 {
				t.Fatal("accepted missing authority")
			}
		}
		Dispatch(args[:])
		if args[0] != 0 || args[1] != ramBase {
			t.Fatal(name, args)
		}
		if mode == 2 {
			dst := machine.mem(ramBase+args[4]+args[9], 1024+khTotal)
			if le64(dst) != 0x13153484b || le64(dst[8:]) != 256|6<<32 || le64(dst[64:]) != 1 || le64(dst[1024:]) != 0x13142484b {
				t.Fatal("bad KHS1")
			}
		}
		runtime.KeepAlive(b)
	}
	runtime.KeepAlive(mem)
	runtime.KeepAlive(roles)
}
