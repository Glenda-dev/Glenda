//go:build glendaguest

package guest

// Private ENV control words, disjoint from registers and extended state.
// 320 is peer capacity, 321 returns candidate slots. Each completion after
// word 323 is (slot, measured ns, op, address, write, execute, cause).
type peerTrap struct {
	op   uint64
	args [4]uint64
}

func (p *page) collectPeers() bool {
	if p[322] > p[320] || p[320] > 7 {
		return false
	}
	seen := uint64(0)
	for i := uint64(0); i < p[322]; i++ {
		off := 324 + 7*i
		slot, op := p[off], p[off+2]
		if slot == 0 || slot > 64 || slot == p[21] || (op != 0 && op != 2 && op != 4) {
			return false
		}
		t := &tasks[slot]
		bit := uint64(1) << (slot - 1)
		if !t.active || t.pendingPeer.op != 0 || seen&bit != 0 || t.shared() != tasks[p[21]].shared() {
			return false
		}
		seen |= bit
	}
	for i := uint64(0); i < p[322]; i++ {
		off := 324 + 7*i
		t := &tasks[p[off]]
		elapsed, op := p[off+1], p[off+2]
		t.usage.thread.user += elapsed
		t.shared().usage.group.user += elapsed
		t.pendingPeer.op = op
		copy(t.pendingPeer.args[:], p[off+3:off+7])
	}
	p[322] = 0
	return true
}

// Only ordinary ready threads of the selected thread group may borrow a
// secondary. No wait cancellation, signal frame or rseq fixup runs on it.
func (p *page) offerPeers(ready uint64) {
	if p[320] == 0 {
		return
	}
	owner := p.groupSlot(&tasks[p[21]])
	mask := uint64(0)
	remaining := p[320]
	for j := uint64(1); j < 64; j++ {
		i := (p[21]+j-1)%64 + 1
		bit := uint64(1) << (i - 1)
		t := &tasks[i]
		if ready&bit == 0 || (i != owner && t.leader != owner) || !t.active || !t.peerReady || t.pendingPeer.op != 0 ||
			t.rseq.addr != 0 || t.exiting || t.blocked || t.parent != 0 || t.setTid != 0 || t.waitnr != 0 || t.alarm != 0 {
			continue
		}
		mask |= bit
		remaining--
		if remaining == 0 {
			break
		}
	}
	p[321] = mask
}
