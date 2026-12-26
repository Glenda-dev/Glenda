package fixture

import (
	"slices"
	"strings"
	"testing"
)

func TestSelection(t *testing.T) {
	for _, arches := range [][]string{{"riscv64", "aarch64"}, {"x86_64"}, {"loongarch64"}, {"aarch64", "riscv64", "x86_64"}} {
		t.Setenv("GLENDA_TEST_ARCHES", strings.Join(arches, " "))
		if got := Arches(t); !slices.Equal(got, arches) {
			t.Fatal(got)
		}
	}
}
