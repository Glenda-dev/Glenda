package persona_test

import (
	"os"
	"strconv"
	"strings"
	"testing"

	"glenda/services/persona/linux"
)

func TestFrozenRoutes(t *testing.T) {
	data, err := os.ReadFile("../../docs/design/LINUX_SYSCALL_MATRIX_V1.md")
	if err != nil {
		t.Fatal(err)
	}
	for machine, column := range map[linux.Machine]int{linux.ARM64: 3, linux.RV64: 4} {
		table, err := linux.NewTable(machine)
		if err != nil {
			t.Fatal(err)
		}
		seen := make(map[uint64]bool)
		for line := range strings.Lines(string(data)) {
			if !strings.HasPrefix(line, "| `") {
				continue
			}
			f := strings.Split(line, "|")
			for i := range f {
				f[i] = strings.TrimSpace(f[i])
			}
			if f[column] == "—" {
				continue
			}
			n, err := strconv.ParseUint(f[column], 10, 64)
			if err != nil || seen[n] {
				t.Fatal(line)
			}
			seen[n] = true
			r, ok := table.Lookup(n)
			if n >= 470 {
				if ok {
					t.Fatal(line)
				}
				continue
			}
			policy := f[6]
			if n == 294 {
				policy = "E+ENOSYS"
				if machine == linux.RV64 {
					policy = "unresolved"
				}
			}
			if !ok || r.Name != strings.Trim(f[1], "`") || r.Policy != policy || r.Method != f[7] {
				t.Fatalf("%d %+v %s", machine, r, line)
			}
		}
		if machine == linux.ARM64 && len(seen) != 327 || machine == linux.RV64 && len(seen) != 326 {
			t.Fatal(len(seen))
		}
	}
}
