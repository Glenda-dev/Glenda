package launch

import (
	"strconv"
	"strings"
	"testing"
)

func TestCPUCount(t *testing.T) {
	for n := 1; n <= 256; n++ {
		if gnaCPUCount(strconv.Itoa(n)) != int32(n) {
			t.Fatal(n)
		}
	}
	for _, s := range []string{"", "0", "000", "-1", "+1", "257", "1\x00", " 2", "2 ", "0xff", "二", strings.Repeat("9", 1024)} {
		if gnaCPUCount(s) != 0 {
			t.Fatalf("accepted invalid CPU count %q", s)
		}
	}
}
