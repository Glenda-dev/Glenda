package cluster

import (
	"bytes"
	"go.etcd.io/raft/v3"
	pb "go.etcd.io/raft/v3/raftpb"
	"google.golang.org/protobuf/proto"
	"slices"
)

func (n *Node) replica(id uint64) bool {
	return slices.Contains(n.conf.Voters, id) || slices.Contains(n.conf.Learners, id) || slices.Contains(n.conf.VotersOutgoing, id)
}

// Handle consumes a single authenticated MEMBER body. An empty success for
// method 1 indicates delivery only. Re-query methods 2 and 3 with the original
// request after ErrAgain. Admin operations have no network method.
func (n *Node) Handle(peer uint64, method uint32, b []byte) ([]byte, error) {
	if n.failed != nil {
		return nil, n.failed
	}
	p, known := n.m.member(peer)
	r, exists := n.view.Lookup(peer)
	if !known || r.State == Retired {
		return nil, ErrDenied
	}
	if method == 1 {
		if peer == n.self || !n.replica(peer) && !(len(n.conf.Voters) == 0 && p.Voter) {
			return nil, ErrDenied
		}
		return nil, n.step(peer, b)
	}
	if !exists || r.State != Allowed {
		return nil, ErrDenied
	}
	switch method {
	case 2:
		if len(b) != 40 || le.Uint64(b) != peer {
			return nil, ErrInvalid
		}
		c := Command{Command: Register, Node: peer, ExpectedBoot: le.Uint64(b[8:]), Nonce: ID(b[16:32]), OldConfig: le.Uint64(b[32:])}
		if !c.valid() || c.OldConfig != n.view.Config {
			return nil, ErrDenied
		}
		if n.Leader() != n.self {
			return nil, ErrAgain
		}
		if r.Nonce != c.Nonce {
			if c.ExpectedBoot != r.Boot {
				return nil, ErrDenied
			}
			if err := n.propose(c); err != nil {
				return nil, err
			}
			r, _ = n.view.Lookup(peer)
			if r.Nonce != c.Nonce {
				return nil, ErrAgain
			}
		}
		if r.PreviousBoot != c.ExpectedBoot {
			return nil, ErrDenied
		}
		return le.AppendUint64(le.AppendUint64(nil, r.Boot), r.Boot), nil
	case 3:
		if r.Boot == 0 || !slices.Contains(n.conf.Voters, n.self) {
			return nil, ErrDenied
		}
		return n.read(peer, b)
	case 4:
		if len(b) != 8 || r.Boot == 0 {
			return nil, ErrDenied
		}
		if le.Uint64(b) > n.view.Version {
			return nil, ErrAgain
		}
		return n.view.MarshalBinary()
	}
	return nil, ErrInvalid
}

func (n *Node) step(peer uint64, b []byte) error {
	if len(b) > 64<<20 {
		return ErrInvalid
	}
	m := new(pb.Message)
	if proto.Unmarshal(b, m) != nil || m.GetFrom() != peer || m.GetTo() != n.self || len(m.Responses) != 0 || len(m.ProtoReflect().GetUnknown()) != 0 {
		return ErrInvalid
	}
	switch m.GetType() {
	case pb.MsgApp:
		for i, e := range m.Entries {
			if e.GetIndex() != m.GetIndex()+1+uint64(i) || e.GetTerm() == 0 || e.GetTerm() > m.GetTerm() {
				return ErrInvalid
			}
			switch e.GetType() {
			case pb.EntryNormal:
				if len(e.Data) != 0 {
					if _, err := ParseCommand(e.Data); err != nil {
						return err
					}
				}
			case pb.EntryConfChange:
				if proto.Unmarshal(e.Data, new(pb.ConfChange)) != nil {
					return ErrInvalid
				}
			case pb.EntryConfChangeV2:
				if proto.Unmarshal(e.Data, new(pb.ConfChangeV2)) != nil {
					return ErrInvalid
				}
			default:
				return ErrInvalid
			}
		}
	case pb.MsgSnap:
		if _, err := n.validateSnapshot(m.Snapshot); err != nil {
			return err
		}
	case pb.MsgReadIndex, pb.MsgReadIndexResp:
		if len(m.Entries) != 1 || len(m.Entries[0].Data) == 0 {
			return ErrInvalid
		}
	case pb.MsgAppResp, pb.MsgVote, pb.MsgVoteResp, pb.MsgHeartbeat, pb.MsgHeartbeatResp, pb.MsgTimeoutNow, pb.MsgPreVote, pb.MsgPreVoteResp:
		if len(m.Entries) != 0 {
			return ErrInvalid
		}
	default:
		return ErrDenied
	}
	if m.GetType() != pb.MsgSnap && !raft.IsEmptySnap(m.Snapshot) {
		return ErrInvalid
	}
	if err := n.raw.Step(m); err != nil {
		return err
	}
	return n.pump()
}

type readKey struct {
	peer  uint64
	nonce ID
}
type reading struct {
	request, ctx []byte
	index, tick  uint64
}

func (n *Node) complete(r raft.ReadState) {
	for _, q := range n.reads {
		if bytes.Equal(r.RequestCtx, q.ctx) {
			q.index = r.Index
			return
		}
	}
}

func (n *Node) read(peer uint64, b []byte) ([]byte, error) {
	if len(b) != 24 || ID(b[:16]) == (ID{}) {
		return nil, ErrInvalid
	}
	if n.Leader() == 0 || le.Uint64(b[16:]) > n.view.Version {
		return nil, ErrAgain
	}
	key := readKey{peer, ID(b[:16])}
	count := 0
	for k, old := range n.reads {
		if n.ticks-old.tick >= 30 {
			delete(n.reads, k)
			continue
		}
		if k.peer == peer {
			count++
		}
	}
	q := n.reads[key]
	if q != nil && !bytes.Equal(q.request, b) {
		return nil, ErrDenied
	}
	if q == nil {
		if count >= 8 {
			return nil, ErrAgain
		}
		n.readSeq++
		ctx := le.AppendUint64(nil, n.self)
		ctx = le.AppendUint64(ctx, peer)
		ctx = le.AppendUint64(ctx, n.readSeq)
		ctx = append(ctx, b...)
		q = &reading{request: slices.Clone(b), ctx: ctx, tick: n.ticks}
		n.reads[key] = q
		n.raw.ReadIndex(ctx)
		if err := n.pump(); err != nil {
			return nil, err
		}
	}
	if q.index == 0 || q.index > n.view.Applied {
		return nil, ErrAgain
	}
	if q.index < n.view.Version {
		delete(n.reads, key)
		return nil, ErrAgain
	}
	resp := le.AppendUint64(slices.Clone(b[:16]), q.index)
	resp = le.AppendUint64(resp, n.view.Version)
	return le.AppendUint64(resp, n.view.Config), nil
}

func (n *Node) idle() error {
	if n.failed != nil {
		return n.failed
	}
	last, _ := n.storage.LastIndex()
	if n.Leader() != n.self || last != n.view.Applied {
		return ErrAgain
	}
	return nil
}

func (n *Node) propose(c Command) error {
	if err := n.idle(); err != nil {
		return err
	}
	b, err := c.MarshalBinary()
	if err != nil {
		return err
	}
	if err = n.raw.Propose(b); err != nil {
		return err
	}
	return n.pump()
}

// Admin queues an operator-approved command; observe View before assuming
// commitment. drained is the operator's independently verified drain or
// isolation result, never inferred from a timeout or partition.
func (n *Node) Admin(c Command, drained bool) error {
	if !c.valid() || c.OldConfig != n.view.Config {
		return ErrInvalid
	}
	if _, ok := n.m.member(c.Node); !ok {
		return ErrDenied
	}
	r, exists := n.view.Lookup(c.Node)
	switch c.Command {
	case Approve:
		if exists || !n.admitted() {
			return ErrDenied
		}
	case Close:
		if r.State != Allowed || r.Boot != c.ExpectedBoot {
			return ErrDenied
		}
	case Retire:
		if !n.admitted() || !drained || r.State != Closed || n.replica(c.Node) || r.Boot != c.ExpectedBoot {
			return ErrDenied
		}
	default:
		return ErrDenied
	}
	return n.propose(c)
}

const (
	AddLearner uint32 = iota + 1
	Promote
	Remove
)

func (n *Node) Change(op uint32, id uint64, drained bool) error {
	if err := n.idle(); err != nil {
		return err
	}
	if !n.admitted() {
		return ErrDenied
	}
	p, ok := n.m.member(id)
	r, exists := n.view.Lookup(id)
	if !ok || !exists {
		return ErrDenied
	}
	var kind pb.ConfChangeType
	switch op {
	case AddLearner:
		if n.replica(id) || r.State != Allowed {
			return ErrDenied
		}
		kind = pb.ConfChangeAddLearnerNode
	case Promote:
		progress := n.raw.Status().Progress[id]
		if !p.Voter || r.State != Allowed || !progress.IsLearner || progress.Match < n.view.Applied || !progress.RecentActive {
			return ErrDenied
		}
		kind = pb.ConfChangeAddNode
	case Remove:
		if !drained || r.State != Closed || !n.replica(id) || id == n.self {
			return ErrDenied
		}
		kind = pb.ConfChangeRemoveNode
	default:
		return ErrInvalid
	}
	if err := n.raw.ProposeConfChange(&pb.ConfChange{Type: kind.Enum(), NodeId: new(id)}); err != nil {
		return err
	}
	return n.pump()
}

func (n *Node) stage(m Manifest) error {
	m, err := m.normalize()
	if err != nil || m.Cluster != n.m.Cluster || m.Config <= n.m.Config {
		return ErrInvalid
	}
	if n.staged.Config != 0 && n.staged.Digest() != m.Digest() {
		return ErrDenied
	}
	for _, p := range n.m.Members {
		q, ok := m.member(p.Node)
		if !ok || p.Identity != q.Identity || p.Initial != q.Initial || slices.Contains(n.conf.Voters, p.Node) && !q.Voter {
			return ErrDenied
		}
	}
	for _, p := range m.Members {
		if _, ok := n.m.member(p.Node); !ok && p.Initial {
			return ErrDenied
		}
	}
	n.staged = m
	return nil
}

func (n *Node) Stage(m Manifest) error {
	if n.failed != nil {
		return n.failed
	}
	if err := n.stage(m); err != nil {
		return err
	}
	return n.persist()
}

// Activate requires authenticated admin-channel evidence of identical
// staging on every affected node. The old voter set decides the switch.
func (n *Node) Activate(proof map[uint64][32]byte) error {
	if !n.admitted() || n.staged.Config == 0 {
		return ErrDenied
	}
	digest := n.staged.Digest()
	for _, p := range n.staged.Members {
		r, _ := n.view.Lookup(p.Node)
		if r.State != Retired && p.Node != n.self && proof[p.Node] != digest {
			return ErrDenied
		}
	}
	return n.propose(Command{Command: Switch, OldConfig: n.m.Config, NewConfig: n.staged.Config})
}
