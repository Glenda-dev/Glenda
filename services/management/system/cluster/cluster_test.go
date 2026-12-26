package cluster

import (
	"bytes"
	"errors"
	pb "go.etcd.io/raft/v3/raftpb"
	"google.golang.org/protobuf/proto"
	"slices"
	"testing"
)

type memDisk struct {
	b     []byte
	saves int
	fail  bool
}

func (d *memDisk) Load() ([]byte, error) { return slices.Clone(d.b), nil }
func (d *memDisk) Save(b []byte) error {
	if d.fail {
		return ErrDisk
	}
	d.b = slices.Clone(b)
	d.saves++
	return nil
}

type packet struct {
	from uint64
	o    Outbound
}
type group struct {
	t     *testing.T
	m     Manifest
	nodes [5]*Node
	d     [5]memDisk
	cut   [5]bool
	q     []packet
	snaps int
}

func check(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}
func newGroup(t *testing.T) *group {
	g := &group{t: t, m: Manifest{ID{1}, 1, []Member{{3, "c", "C", true, true}, {1, "a", "A", true, true}, {2, "b", "B", true, true}, {4, "d", "D", true, false}}}}
	for i := uint64(1); i <= 3; i++ {
		g.open(i, true)
	}
	g.elect(1)
	return g
}
func (g *group) open(id uint64, fresh bool) {
	n, err := OpenAsync(g.m, id, fresh, &g.d[id], func(o Outbound) error {
		g.q = append(g.q, packet{id, o})
		return nil
	})
	check(g.t, err)
	g.nodes[id] = n
}
func (g *group) elect(id uint64) {
	check(g.t, g.nodes[id].Campaign())
	g.flush()
	if g.nodes[id].Leader() != id {
		g.t.Fatal("no leader", id, g.nodes[id].Progress())
	}
}
func (g *group) flush() {
	for i := 0; len(g.q) != 0; i++ {
		if i > 1000 {
			g.t.Fatal("network failed to settle")
		}
		p := g.q[0]
		g.q = g.q[1:]
		to := p.o.To
		src, dst := g.nodes[p.from], g.nodes[to]
		if g.cut[p.from] || g.cut[to] || dst == nil {
			check(g.t, src.Ack(to, p.o.Seq, false))
			continue
		}
		msg := new(pb.Message)
		check(g.t, proto.Unmarshal(p.o.Body, msg))
		if msg.GetType() == pb.MsgSnap {
			g.snaps++
		}
		b, err := dst.Handle(p.from, p.o.Method, p.o.Body)
		if err != nil {
			if err == ErrDenied && !dst.replica(p.from) && len(dst.conf.Voters) > 0 {
				check(g.t, src.Ack(to, p.o.Seq, false))
				continue
			}
			g.t.Fatalf("%d -> %d %v: %v", p.from, to, msg, err)
		}
		if len(b) != 0 {
			g.t.Fatal("nonempty ack")
		}
		check(g.t, src.Ack(to, p.o.Seq, true))
	}
}
func (g *group) ticks(count int) {
	for range count {
		for _, n := range g.nodes {
			if n != nil {
				check(g.t, n.Tick())
			}
		}
		g.flush()
	}
}
func (g *group) boot(id uint64, nonce ID) uint64 {
	n := g.nodes[id]
	l := g.nodes[n.Leader()]
	b, err := n.BeginBoot(nonce)
	check(g.t, err)
	if _, err = l.Handle(id, 2, b); err != ErrAgain {
		g.t.Fatal("premature", err)
	}
	g.flush()
	resp, err := l.Handle(id, 2, b)
	check(g.t, err)
	if len(resp) != 16 || le.Uint64(resp) != le.Uint64(resp[8:]) {
		g.t.Fatal("boot reply")
	}
	return le.Uint64(resp)
}
func (g *group) read(id, voter uint64, l *Lease, now uint64, nonce ID) []byte {
	b, err := l.Start(now, nonce)
	check(g.t, err)
	if _, err = g.nodes[voter].Handle(id, 3, b); err != ErrAgain {
		g.t.Fatal("premature read", err)
	}
	g.flush()
	resp, err := g.nodes[voter].Handle(id, 3, b)
	check(g.t, err)
	return resp
}

func TestBootRestart(t *testing.T) {
	g := newGroup(t)
	boot := g.boot(2, ID{10})
	if boot != 5 {
		t.Fatal(boot)
	}
	g.boot(1, ID{11})
	b, err := g.nodes[2].BeginBoot(ID{10})
	check(t, err)
	for i := uint64(1); i <= 3; i++ {
		g.open(i, false)
	}
	g.elect(3)
	replay, err := g.nodes[2].BeginBoot(ID{10})
	check(t, err)
	if !bytes.Equal(b, replay) {
		t.Fatal("lost boot nonce")
	}
	resp, err := g.nodes[3].Handle(2, 2, b)
	check(t, err)
	if le.Uint64(resp[8:]) != boot {
		t.Fatal("retry changed version")
	}
	if _, err = g.nodes[3].Handle(1, 2, b); err != ErrInvalid {
		t.Fatal(err)
	}
	b[8] = byte(boot)
	if _, err = g.nodes[3].Handle(2, 2, b); err != ErrDenied {
		t.Fatal(err)
	}
	b[8] = 0
	next := g.boot(2, ID{12})
	if next <= boot {
		t.Fatal(next)
	}
	if _, err = g.nodes[3].Handle(2, 2, b); err != ErrDenied {
		t.Fatal(err)
	}
	if _, err = OpenAsync(g.m, 1, false, new(memDisk), func(Outbound) error { return nil }); err != ErrDisk {
		t.Fatal("empty voter")
	}
	g.d[1].b[2] ^= 1
	if _, err = OpenAsync(g.m, 1, false, &g.d[1], func(Outbound) error { return nil }); err != ErrDisk {
		t.Fatal("corrupt voter")
	}
}

func TestConfirmation(t *testing.T) {
	g := newGroup(t)
	boot := g.boot(2, ID{10})
	lease := NewLease(g.m.Cluster, 2, boot, 1)
	resp := g.read(2, 3, lease, 10*AttemptNS, ID{11})
	if lease.Confirm(12_700_000_000, resp) != ErrNeedView {
		t.Fatal("view required")
	}
	v, err := g.nodes[3].Handle(2, 4, lease.ViewRequest())
	check(t, err)
	check(t, lease.Install(12_700_000_000, v))
	if !lease.Valid(12_999_999_999) || lease.Valid(13_000_000_000) {
		t.Fatal("late refresh")
	}
	if lease.Install(13_000_000_000, v) == nil || lease.Confirm(13_000_000_000, resp) == nil {
		t.Fatal("replay")
	}
	resp = g.read(2, 1, lease, 14*AttemptNS, ID{12})
	check(t, lease.Confirm(14*AttemptNS+1, resp))
	g.cut[1] = true
	g.cut[2] = true
	req, err := lease.Start(15*AttemptNS, ID{13})
	check(t, err)
	if _, err = g.nodes[1].Handle(2, 3, req); err != ErrAgain {
		t.Fatal(err)
	}
	g.ticks(30)
	if _, err = g.nodes[1].Handle(2, 3, req); err != ErrAgain || !lease.Valid(16*AttemptNS) || lease.Valid(17*AttemptNS) {
		t.Fatal("partition refreshed")
	}
	g.cut = [5]bool{}
	g.ticks(60)
	if g.nodes[1].Leader() == 0 {
		t.Fatal("failed reconnect")
	}
}
func TestUnavailableDisk(t *testing.T) {
	g := newGroup(t)
	g.d[1].fail = true
	b, err := g.nodes[2].BeginBoot(ID{11})
	check(t, err)
	if _, err = g.nodes[1].Handle(2, 2, b); err != ErrDisk || len(g.q) != 0 {
		t.Fatal("sent before save")
	}
	if g.nodes[1].Tick() != ErrDisk {
		t.Fatal("continued on error")
	}
}
func TestNetworkBoundary(t *testing.T) {
	g := newGroup(t)
	n := g.nodes[1]
	for _, typ := range []pb.MessageType{pb.MsgHup, pb.MsgBeat, pb.MsgStorageAppend, pb.MsgStorageApply, pb.MsgProp, pb.MsgUnreachable, pb.MsgStorageApplyResp, pb.MsgStorageAppendResp, pb.MsgTransferLeader, pb.MsgSnapStatus, pb.MsgHeartbeat} {
		m := &pb.Message{Type: typ.Enum(), From: new(uint64(2)), To: new(uint64(1))}
		if typ == pb.MsgHeartbeat {
			m.Responses = []*pb.Message{{}}
		}
		b, err := proto.Marshal(m)
		check(t, err)
		if _, err = n.Handle(2, 1, b); err == nil {
			t.Fatal(typ)
		}
	}
	check(t, n.CheckPeer(2, "b", 1, g.m.Digest()))
	if !errors.Is(n.CheckPeer(2, "a", 1, g.m.Digest()), ErrDenied) {
		t.Fatal("identity mismatch")
	}
}

func (g *group) admit() {
	boot := g.boot(1, ID{86})
	lease := NewLease(g.m.Cluster, 1, boot, 1)
	n := g.nodes[1]
	check(g.t, lease.Observe(n.View()))
	resp := g.read(1, 1, lease, 0, ID{87})
	check(g.t, lease.Confirm(1, resp))
	n.BindLease(lease, func() uint64 { return 2 })
}

func TestLearner(t *testing.T) {
	g := newGroup(t)
	g.admit()
	n := g.nodes[1]
	if n.Change(AddLearner, 4, false) != ErrDenied {
		t.Fatal("before approval")
	}
	check(t, n.Admin(Command{Command: Approve, Node: 4, OldConfig: 1}, false))
	g.flush()
	g.open(4, true)
	check(t, n.Change(AddLearner, 4, false))
	if n.Change(Promote, 4, false) != ErrAgain {
		t.Fatal("premature")
	}
	g.flush()
	g.ticks(3)
	check(t, n.Change(Promote, 4, false))
	g.flush()
	if !slices.Contains(n.conf.Voters, uint64(4)) {
		t.Fatal("not promoted")
	}
	boot := g.boot(4, ID{71})
	if n.Change(Remove, 4, true) != ErrDenied {
		t.Fatal("before close")
	}
	check(t, n.Admin(Command{Command: Close, Node: 4, ExpectedBoot: boot, OldConfig: 1}, false))
	g.flush()
	if n.Change(Remove, 4, false) != ErrDenied {
		t.Fatal("undrained")
	}
	check(t, n.Change(Remove, 4, true))
	g.flush()
	check(t, n.Admin(Command{Command: Retire, Node: 4, ExpectedBoot: boot, OldConfig: 1}, true))
	g.flush()
	if n.Admin(Command{Command: Approve, Node: 4, OldConfig: 1}, false) != ErrDenied {
		t.Fatal("rebound")
	}
	if n.CheckPeer(4, "d", 1, g.m.Digest()) != ErrDenied {
		t.Fatal("retired")
	}
}
func TestLostReceiptAndSnapshot(t *testing.T) {
	g := newGroup(t)
	n := g.nodes[1]
	g.cut[3] = true
	for i := 1; i <= 140; i++ {
		g.boot(2, ID{byte(i)})
	}
	g.cut[3] = false
	g.ticks(4)
	if g.snaps == 0 || g.nodes[3].view.Version != n.view.Version {
		t.Fatal("missed snapshot", g.snaps, g.nodes[3].Progress(), n.Progress())
	}
	g.open(3, false)
	if g.nodes[3].view.Version != n.view.Version {
		t.Fatal("snapshot recovery")
	}
	check(t, n.Tick())
	if len(g.q) == 0 {
		t.Fatal("no receipts")
	}
	p := g.q[0]
	if n.Ack(p.o.To+1, p.o.Seq, true) != ErrDenied {
		t.Fatal("mismatched receipt")
	}
	check(t, n.Disconnect(p.o.To))
	if n.Ack(p.o.To, p.o.Seq, true) != ErrDenied {
		t.Fatal("late receipt")
	}
}
func TestManifestSwitch(t *testing.T) {
	g := newGroup(t)
	g.admit()
	m := g.m
	m.Config++
	m.Members = slices.Clone(m.Members)
	m.Members[0].Address = "C-prime"
	for i := uint64(1); i <= 3; i++ {
		check(t, g.nodes[i].Stage(m))
	}
	n := g.nodes[1]
	if n.Activate(nil) != ErrDenied {
		t.Fatal("unverified change")
	}
	digest := m.Digest()
	check(t, n.Activate(map[uint64][32]byte{2: digest, 3: digest, 4: digest}))
	g.flush()
	g.m = m
	for i := uint64(1); i <= 3; i++ {
		g.open(i, false)
		if g.nodes[i].view.Config != m.Config {
			t.Fatal("persisted old config")
		}
	}
}

func TestOverlappingConfirmations(t *testing.T) {
	g := newGroup(t)
	boot := g.boot(2, ID{10})
	l := NewLease(g.m.Cluster, 2, boot, 1)
	n := g.nodes[1]
	check(t, l.Observe(n.View()))
	var requests [3][]byte
	for i := range requests {
		req, err := l.Start(uint64(i)*AttemptNS, ID{byte(1 + i)})
		check(t, err)
		requests[i] = req
		if _, err = n.Handle(2, 3, req); err != ErrAgain {
			t.Fatal("uncommitted confirmation", err)
		}
		g.flush()
		g.ticks(8)
	}
	// Retrying an old request must still find its own ReadState when two
	// newer challenges from that peer have also completed.
	for _, i := range []int{0, 2, 1} {
		b, err := n.Handle(2, 3, requests[i])
		check(t, err)
		check(t, l.Confirm(2700000000, b))
		if l.Confirm(2700000000, b) == nil {
			t.Fatal("replayed reply")
		}
	}
	if !l.Valid(4999999999) || l.Valid(5000000000) {
		t.Fatal("wrong deadline")
	}
	if l.Valid(4000000000) {
		t.Fatal("monotonic rollback")
	}
}

type interrupted struct {
	memDisk
	stop int
}

func (d *interrupted) Save(b []byte) error {
	if d.saves == d.stop {
		return ErrDisk
	}
	return d.memDisk.Save(b)
}
func TestRecoverCommittedTail(t *testing.T) {
	g := newGroup(t)
	d := &interrupted{stop: 1}
	send := func(Outbound) error { return nil }
	// Interrupt between saving the first Ready and persisting the applied
	// view. Recovery must apply the stable committed membership exactly once.
	if _, err := OpenAsync(g.m, 1, true, d, send); err != ErrDisk {
		t.Fatal(err)
	}
	d.stop = -1
	n, err := OpenAsync(g.m, 1, false, d, send)
	check(t, err)
	if n.Progress().Applied != 3 || len(n.conf.Voters) != 3 {
		t.Fatal(n.Progress())
	}
	before := slices.Clone(d.b)
	n, err = OpenAsync(g.m, 1, false, d, send)
	check(t, err)
	if n.Progress().Applied != 3 || !bytes.Equal(before, d.b) {
		t.Fatal("reapplied entries")
	}
}

func TestCodecBoundaries(t *testing.T) {
	g := newGroup(t)
	g.boot(1, ID{1})
	b, err := g.nodes[1].View().MarshalBinary()
	check(t, err)
	if len(b) != 56+3*48 || le.Uint64(b[40:]) != 5 || le.Uint64(b[56:]) != 1 {
		t.Fatal("layout")
	}
	for _, offset := range []int{0, 4, 48, 52, 56, 56 + 44, 104, 152} {
		c := slices.Clone(b)
		c[offset] = 0
		if offset == 4 || offset == 52 || offset == 56+44 {
			c[offset] = 1
		}
		if _, err := ParseView(c); err == nil {
			t.Fatal(offset)
		}
	}
	cmd := Command{Command: Register, Node: 2, OldConfig: 1, Nonce: ID{4}}
	raw, err := cmd.MarshalBinary()
	check(t, err)
	if len(raw) != 56 || raw[24] != 4 || le.Uint64(raw[40:]) != 1 {
		t.Fatal("GCM1")
	}
	if d, err := ParseCommand(raw); err != nil || d != cmd {
		t.Fatal(err)
	}
}
