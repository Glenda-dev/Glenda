//go:build !glendaguest

package guest

import "testing"

func stmt(op uint16, k uint32) uint64 { return uint64(op) | uint64(k)<<32 }
func branch(op uint16, k uint32, yes, no byte) uint64 {
	return stmt(op, k) | uint64(yes)<<16 | uint64(no)<<24
}
func verifyProgram(t *testing.T, f *filterProgram, expected bool, code ...uint64) {
	t.Helper()
	f.count = uint32(copy(f.code[:], code))
	var masks [4096]uint16
	if f.valid(&masks) != expected {
		t.Fatalf("unexpected verifier result for %x", code)
	}
}
func TestFilterVerifier(t *testing.T) {
	var f filterProgram
	ok := stmt(6, scAllow)
	for _, bad := range [][]uint64{
		{}, {stmt(0, 1)}, {0xffff, ok}, {stmt(0x20, 64), ok}, {stmt(0x20, 6), ok},
		{stmt(0x02, 16), ok}, {stmt(0x60, 16), ok}, {stmt(0x61, 1), ok},
		{stmt(0x34, 0), ok}, {stmt(0x74, 32), ok}, {stmt(5, 0xffffffff), ok},
		{branch(0x15, 1, 0, 1), ok}, {branch(0x45, 1, 1, 0), ok},
		{branch(0x15, 1, 0, 1), stmt(2, 1), stmt(0x60, 1), ok},
	} {
		verifyProgram(t, &f, false, bad...)
	}
	verifyProgram(t, &f, true, branch(0x15, 1, 0, 2), stmt(2, 1), stmt(5, 1), stmt(3, 1), stmt(0x60, 1), ok)
	f.count = 4097
	var masks [4096]uint16
	if f.valid(&masks) {
		t.Fatal("oversized program")
	}
}
func TestFilterInterpreter(t *testing.T) {
	input := seccompData{0xc000003e00000001, 0xfeedfacecafebeef, 0x12345678ffffffff, 0, 0, 0, 0, 0x7777777788888888}
	var f filterProgram
	deny, allow := stmt(6, scErrno|13), stmt(6, scAllow)
	verifyProgram(t, &f, true, stmt(0x20, 4), branch(0x15, 0xc000003e, 1, 0), stmt(6, scKillProcess),
		stmt(0x20, 0), branch(0x15, 1, 0, 3), stmt(0x20, 60), branch(0x15, 0x77777777, 0, 1), deny, allow)
	if f.run(&input) != scErrno|13 {
		t.Fatal("missed architecture or high argument word")
	}
	input[0]++
	if f.run(&input) != scAllow {
		t.Fatal("wrong syscall selected")
	}
	input[0] = 1
	if f.run(&input) != scKillProcess {
		t.Fatal("missing architecture guard")
	}
	for _, tc := range []struct {
		op      uint16
		k, want uint32
	}{
		{0x04, 3, 13}, {0x14, 3, 7}, {0x24, 3, 30}, {0x34, 3, 3}, {0x44, 3, 11},
		{0x54, 3, 2}, {0x64, 3, 80}, {0x74, 3, 1}, {0xa4, 3, 9},
	} {
		for _, x := range []uint16{0, 8} {
			verifyProgram(t, &f, true, stmt(0, 10), stmt(1, tc.k), stmt(tc.op|x, tc.k), stmt(0x16, 0))
			if got := f.run(&input); got != tc.want {
				t.Fatalf("op %#x: %d", tc.op|x, got)
			}
		}
	}
	verifyProgram(t, &f, true, stmt(0, 42), stmt(0x3c, 0), allow)
	if f.run(&input) != scKillThread {
		t.Fatal("division by zero")
	}
	verifyProgram(t, &f, true, stmt(0x80, 0), stmt(0x07, 0), stmt(3, 4), stmt(0x60, 4), stmt(0x84, 0), stmt(0x16, 0))
	if f.run(&input) != ^uint32(63) {
		t.Fatal("length or scratch")
	}
}
func TestFilterPrecedence(t *testing.T) {
	if combineFilter(scErrno|2, scErrno|13) != scErrno|2 ||
		combineFilter(scErrno, scTrap|2) != scTrap|2 ||
		combineFilter(scKillThread, scKillProcess) != scKillProcess ||
		combineFilter(scAllow, 0x70000000) != scKillProcess {
		t.Fatal("stack priority")
	}
}
