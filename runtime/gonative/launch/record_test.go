package launch

import (
	"bytes"
	"encoding/binary"
	"strings"
	"testing"
	"unsafe"
)

var order = binary.LittleEndian

func fixture() []byte {
	b := make([]byte, 168, 320)
	for i, v := range []uint64{0x31414e47, 93, 0x800000, 23, 0x800000, 8 << 20, 3 | 2<<32, 2} {
		order.PutUint64(b[8*i:], v)
	}
	add := func(pos int, s string) {
		order.PutUint32(b[pos:], uint32(len(b)))
		order.PutUint32(b[pos+4:], uint32(len(s)))
		b = append(b, s...)
		b = append(b, 0)
	}
	add(64, "/init")
	add(72, "")
	add(80, "\xff")
	add(88, "USER")
	add(96, "a=b")
	add(104, "EMPTY")
	add(112, "")
	add(120, "other_1")
	add(128, "svc_v2.Queue4@1.27.0")
	order.PutUint64(b[136:], 73)
	add(144, "rt.platform")
	add(152, "glenda.platform.Target@1.0.0")
	order.PutUint64(b[160:], 0x300000012)
	return b
}

func TestLaunchSnapshot(t *testing.T) {
	b := fixture()
	original := bytes.Clone(b)
	var vec [gnaMaxItems + 2]uintptr
	var env [gnaMaxBytes]byte
	for i := range vec {
		vec[i] = 77
	}
	n, h, ok := gnaDecode(b, &vec, &env)
	if !ok || n != 3 || h != 0x300000012 || vec[3] != 0 || vec[6] != 0 {
		t.Fatalf("argc=%d target=%x valid=%v", n, h, ok)
	}
	for i := 0; i < int(n); i++ {
		if vec[i] != uintptr(unsafe.Pointer(&b[gna32(b, 64+8*i)])) {
			t.Fatal("argv pointer", i)
		}
	}
	if vec[4] != uintptr(unsafe.Pointer(&env[0])) || vec[5] != vec[4]+9 || !bytes.HasPrefix(env[:], []byte("USER=a=b\x00EMPTY=\x00")) {
		t.Fatal("environment layout")
	}
	if !bytes.Equal(original, b) {
		t.Fatal("modified read-only directory")
	}
	if allocs := testing.AllocsPerRun(100, func() { gnaDecode(b, &vec, &env) }); allocs != 0 {
		t.Fatalf("decoder allocated %v times", allocs)
	}
}
func TestInvalidLaunch(t *testing.T) {
	check := func(tag string, b []byte) {
		t.Helper()
		if n, h, ok := gnaDecode(b, new([gnaMaxItems + 2]uintptr), new([gnaMaxBytes]byte)); ok || n != 0 || h != 0 {
			t.Fatalf("accepted %s", tag)
		}
	}
	b := fixture()
	for i := 0; i < len(b); i++ {
		check("truncated", b[:i])
	}
	check("oversized", append(b, make([]byte, gnaMaxBytes)...))
	for _, at := range []int{4, 48, 52, 56, 60, 64, 68, 80, 84, 104, 108, 120, 124, 152, 156} {
		v := fixture()
		order.PutUint32(v[at:], ^uint32(0))
		check("overflow or reserved field", v)
	}
	for _, at := range []int{0, 8, 24, 136, 160} {
		v := fixture()
		clear(v[at : at+8])
		check("zero field", v)
	}
	for _, change := range []func([]byte){
		func(v []byte) { copy(v[104:], v[88:96]) },
		func(v []byte) { copy(v[120:], v[144:152]) },
		func(v []byte) { order.PutUint32(v[72:], 166) },
		func(v []byte) { v[gna32(v, 64)+1] = 0 },
		func(v []byte) { v[gna32(v, 88)] = '=' },
		func(v []byte) { v[gna32(v, 120)] = '/' },
		func(v []byte) { v[gna32(v, 128)] = '.' },
		func(v []byte) { v[gna32(v, 144)] = 'x' },
		func(v []byte) { v[len(v)-2] = '1' },
		func(v []byte) { v[len(v)-1] = 'x' },
	} {
		v := fixture()
		change(v)
		check("bad text or grant", v)
	}
}

func TestProtocolIdentity(t *testing.T) {
	for _, s := range []string{"p.A@0.0.0", "glenda.platform.Target@1.0.0", "x_2.y.Http2@18446744073709551615.9.0"} {
		if !gnaProtocol(s) {
			t.Fatal(s)
		}
	}
	for _, s := range []string{"", "X@1.2.3", "a.A", "a.A@", "a.A@1.0", "a.A@1.9.", "a.A@01.0.0", "a.A@1.a.0", "a.A@1.0.1+x", "a.A@1.0.18446744073709551616", "a.A@1.0." + strings.Repeat("9", 128), "a._A@1.2.3", "a.a@1.2.3", "a.上@1.2.3", "a.u32.A@1.2.3", "enum.A@1.2.3", "a..A@1.2.3"} {
		if gnaProtocol(s) {
			t.Fatal(s)
		}
	}
}

func FuzzLaunch(f *testing.F) {
	f.Add(fixture())
	f.Add([]byte("GNA1"))
	f.Fuzz(func(t *testing.T, b []byte) {
		var vec [gnaMaxItems + 2]uintptr
		var env [gnaMaxBytes]byte
		n, h, ok := gnaDecode(b, &vec, &env)
		if ok && (n < 0 || n > gnaMaxItems || vec[n] != 0 || h == 0) {
			t.Fatal("invalid successful result")
		}
	})
}
