// Built by overlay.py in a temporary package with the generated runtime decoder.
package launch

import (
	"bytes"
	"strconv"
	"testing"
)

func TestNativeEnv(t *testing.T) {
	for _, n := range []int{0, 1, 2, 4, 8, 64, 256, 257} {
		b := fixture()
		add := func(at int, s string) {
			order.PutUint32(b[at:], uint32(len(b)))
			order.PutUint32(b[at+4:], uint32(len(s)))
			b = append(b, s...)
			b = append(b, 0)
		}
		add(88, "GLENDA_NCPU")
		add(96, strconv.Itoa(n))
		add(104, "GOMAXPROCS")
		add(112, "3")
		var v [gnaMaxItems + 2]uintptr
		var env [gnaMaxBytes]byte
		glendaNCPU = 0
		_, _, ok := gnaDecode(b, &v, &env)
		if ok != (n > 0 && n <= 256) {
			t.Fatal("bad CPU acceptance", n)
		}
		if ok && (glendaNCPU != int32(n) || !bytes.HasPrefix(env[:], []byte("GLENDA_NCPU="+strconv.Itoa(n)+"\x00GOMAXPROCS=3\x00"))) {
			t.Fatal("bad CPU propagation", n)
		}
	}
}
