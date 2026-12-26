package guest

import "testing"

func TestX86Numbers(t *testing.T) {
	for _, pair := range [][2]uint64{
		{0, 63}, {1, 64}, {3, 57}, {5, 80}, {9, 222}, {13, 134}, {15, 139}, {39, 172},
		{60, 93}, {63, 160}, {202, 98}, {206, 0}, {207, 1}, {208, 4}, {209, 2}, {210, 3}, {231, 94}, {233, 21}, {257, 56}, {262, 79},
		{281, 22}, {290, 19}, {291, 20}, {318, 278}, {332, 291}, {435, 435},
		{0x40000000, ^uint64(0)}, {400, ^uint64(0)}, {^uint64(0), ^uint64(0)},
	} {
		if got := x86Number(pair[0]); got != pair[1] {
			t.Fatalf("x86 syscall %d -> %d, want %d", pair[0], got, pair[1])
		}
	}
}

func TestX86Arguments(t *testing.T) {
	const cwd = ^uint64(99)
	for _, tc := range []struct {
		n    uint64
		want x86Call
	}{
		{2, x86Call{56, cwd, 1, 2, 3, 0, 0}},
		{6, x86Call{79, cwd, 1, 2, 0x100, 0, 0}},
		{22, x86Call{59, 1, 0, 0, 0, 0, 0}},
		{33, x86Call{24, 1, 2, 0, 0, 0, 0}},
		{56, x86Call{220, 1, 2, 3, 5, 4, 0}},
		{57, x86Call{220, 17, 0, 0, 0, 0, 0}},
		{58, x86Call{220, 0x4111, 0, 0, 0, 0, 0}},
		{82, x86Call{38, cwd, 1, cwd, 2, 0, 0}},
		{88, x86Call{36, 1, cwd, 2, 0, 0, 0}},
		{94, x86Call{54, cwd, 1, 2, 3, 0x100, 0}},
		{158, x86Call{x86Legacy + 158, 1, 2, 3, 4, 5, 6}},
		{232, x86Call{22, 1, 2, 3, 4, 0, 0}},
		{281, x86Call{22, 1, 2, 3, 4, 5, 6}},
		{282, x86Call{74, 1, 2, 3, 0, 0, 0}},
		{289, x86Call{74, 1, 2, 3, 4, 5, 6}},
	} {
		if got := decodeX86(tc.n, 1, 2, 3, 4, 5, 6); got != tc.want {
			t.Fatalf("x86 syscall %d: got %+v want %+v", tc.n, got, tc.want)
		}
	}
}
