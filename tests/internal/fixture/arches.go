// Package fixture selects exactly the Alpine inputs requested by xtask.
package fixture

import (
	"os"
	"strings"
	"testing"
)

var machines = map[string]uint16{"riscv64": 243, "aarch64": 183, "x86_64": 62, "loongarch64": 258}

func Machine(arch string) uint16 { return machines[arch] }

func Arches(t testing.TB) []string {
	t.Helper()
	value, set := os.LookupEnv("GLENDA_TEST_ARCHES")
	if !set {
		value = "aarch64 riscv64"
		if os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
			value += " x86_64"
		}
	}
	arches := strings.Fields(value)
	if len(arches) == 0 {
		t.Fatal("no Alpine test architectures")
	}
	seen := make(map[string]bool)
	for _, arch := range arches {
		if Machine(arch) == 0 || seen[arch] {
			t.Fatalf("invalid or repeated Alpine architecture %q", arch)
		}
		seen[arch] = true
	}
	return arches
}
