package control

import (
	"fmt"
	"testing"
)

// Populate the service's in-memory state outside the timed loop. This
// measures an already-bound method check and a repeated registration.
// The size of the persistent history is held fixed in the latter case.
func benchmarkBranches(tb testing.TB, n int) (*Resource, Request) {
	tb.Helper()
	e := env{self: a}
	r, err := OpenResource(e.local(), root, 1, &policy{bound: true})
	if err != nil {
		tb.Fatal(err)
	}
	v := &r.j.v
	v.Branches = make([]branchRecord, n)
	var req Request
	for i := range v.Branches {
		id := ID{11, uint64(i + 1)}
		req = Request{Method: 3, Object: root, Expected: 1, Op: Op{11, id.Serial}, Receiver: b, Point: c,
			Bind: Binding{ID{11, 1}, ID{11, 2}, id, 2, root, 1, "glenda.storage.Block@1.2.0", []uint32{1, 2}}}
		v.Branches[i] = branchRecord{ID: id, Generation: 2, Links: []link{{Registration: req, Manager: a, Enabled: true}}}
	}
	v.History = []action{{Peer: a, Request: req}}
	return r, req
}

func BenchmarkBranchAccess(bench *testing.B) {
	for _, n := range []int{1, 128, 4096, 100000} {
		bench.Run(fmt.Sprintf("branches=%d", n), func(bench *testing.B) {
			r, _ := benchmarkBranches(bench, n)
			bench.ReportAllocs()
			slot := 0
			for bench.Loop() {
				slot = (slot + 8191) % n
				if !r.CanUse(ID{11, uint64(slot + 1)}, 2, c, 2) {
					bench.Fatal("missing bound branch")
				}
			}
		})
	}
}

func BenchmarkBranchReceipt(bench *testing.B) {
	for _, n := range []int{1, 4096, 100000} {
		bench.Run(fmt.Sprintf("branches=%d", n), func(bench *testing.B) {
			r, q := benchmarkBranches(bench, n)
			bench.ReportAllocs()
			for bench.Loop() {
				if _, err := r.Handle(a, q); err != nil {
					bench.Fatal(err)
				}
			}
		})
	}
}
