package cluster

import (
	"fmt"
	"slices"

	"go.etcd.io/raft/v3"
	pb "go.etcd.io/raft/v3/raftpb"
	"google.golang.org/protobuf/proto"
)

// Disk atomically replaces one durable generation. Save must not acknowledge
// until stable, including metadata. A torn write must leave the old generation
// loadable. Empty storage does not authorize reusing a voter identity.
type Disk interface {
	Load() ([]byte, error)
	Save([]byte) error
}

// Send returns only after transport receipt. Use OpenAsync when receipt is
// delivered on the event loop. Neither callback may reenter its sender.
type Send func(to uint64, method uint32, body []byte) error
type Outbound struct {
	Seq, To uint64
	Method  uint32
	Body    []byte
}
type delivery struct {
	peer, tick uint64
	snapshot   bool
}
type Status struct{ Term, Leader, Commit, Applied, Version, Config uint64 }

type Node struct {
	lease      *Lease
	nowNS      func() uint64
	self       uint64
	m          Manifest
	staged     Manifest
	disk       Disk
	raw        *raft.RawNode
	storage    *raft.MemoryStorage
	conf       *pb.ConfState
	view       View
	send       func(Outbound) error
	async      bool
	seq, ticks uint64
	pending    map[uint64]delivery
	reads      map[readKey]*reading
	readSeq    uint64
	boot       []byte
	failed     error
}

func Open(m Manifest, self uint64, fresh bool, d Disk, send Send) (*Node, error) {
	if send == nil {
		return nil, ErrInvalid
	}
	return open(m, self, fresh, d, func(o Outbound) error { return send(o.To, o.Method, o.Body) }, false)
}

func OpenAsync(m Manifest, self uint64, fresh bool, d Disk, send func(Outbound) error) (*Node, error) {
	return open(m, self, fresh, d, send, true)
}

func open(m Manifest, self uint64, fresh bool, d Disk, send func(Outbound) error, async bool) (*Node, error) {
	m, err := m.normalize()
	if err != nil || d == nil || send == nil {
		return nil, ErrInvalid
	}
	me, ok := m.member(self)
	if !ok {
		return nil, ErrDenied
	}
	n := &Node{m: m, self: self, disk: d, storage: raft.NewMemoryStorage(), conf: &pb.ConfState{}, send: send, async: async, pending: map[uint64]delivery{}, reads: map[readKey]*reading{}}
	n.view = View{Cluster: m.Cluster, Config: m.Config}
	var peers []raft.Peer
	for _, p := range m.Members {
		if p.Initial {
			n.view.Members = append(n.view.Members, Record{Node: p.Node, State: Allowed})
			if p.Voter {
				peers = append(peers, raft.Peer{ID: p.Node})
			}
		}
	}
	if len(peers) == 0 {
		return nil, ErrInvalid
	}
	image, err := d.Load()
	if err != nil || fresh != (len(image) == 0) {
		return nil, ErrDisk
	}
	if !fresh {
		if err = n.restore(image); err != nil {
			return nil, err
		}
	}
	n.raw, err = raft.NewRawNode(&raft.Config{
		ID: self, ElectionTick: 10, HeartbeatTick: 1, Storage: n.storage, Applied: n.view.Applied,
		MaxSizePerMsg: 64 << 10, MaxInflightMsgs: 64, MaxUncommittedEntriesSize: 1 << 20,
		PreVote: true, CheckQuorum: true, ReadOnlyOption: raft.ReadOnlySafe,
		DisableProposalForwarding: true, Logger: quiet{},
	})
	if err != nil {
		return nil, err
	}
	if fresh {
		if me.Initial && me.Voter {
			if err = n.raw.Bootstrap(peers); err != nil {
				return nil, err
			}
		} else if err = n.persist(); err != nil {
			return nil, err
		}
	}
	if err = n.pump(); err != nil {
		return nil, err
	}
	return n, nil
}

func (n *Node) View() View     { v := n.view; v.Members = slices.Clone(v.Members); return v }
func (n *Node) Leader() uint64 { return n.raw.BasicStatus().Lead }
func (n *Node) Progress() Status {
	s := n.raw.BasicStatus()
	return Status{s.GetTerm(), s.Lead, s.GetCommit(), n.view.Applied, n.view.Version, n.view.Config}
}

func (n *Node) CheckPeer(id uint64, identity string, config uint64, digest [32]byte) error {
	if n.failed != nil {
		return n.failed
	}
	p, ok := n.m.member(id)
	r, _ := n.view.Lookup(id)
	if !ok || identity != p.Identity || config != n.m.Config || digest != n.m.Digest() || r.State == Retired {
		return ErrDenied
	}
	return nil
}

func (n *Node) Campaign() error {
	if n.failed != nil {
		return n.failed
	}
	if !slices.Contains(n.conf.Voters, n.self) {
		return ErrDenied
	}
	if err := n.raw.Campaign(); err != nil {
		return err
	}
	return n.pump()
}

// Tick advances the election clock by 100ms. It does not renew a lease.
func (n *Node) Tick() error {
	if n.failed != nil {
		return n.failed
	}
	n.ticks++
	for seq, p := range n.pending {
		if n.ticks-p.tick >= 10 {
			delete(n.pending, seq)
			n.report(p, false)
		}
	}
	n.raw.Tick()
	return n.pump()
}

func (n *Node) Ack(peer, seq uint64, ok bool) error {
	if n.failed != nil {
		return n.failed
	}
	p, found := n.pending[seq]
	if !found || p.peer != peer {
		return ErrDenied
	}
	delete(n.pending, seq)
	n.report(p, ok)
	return n.pump()
}

// Disconnect drops all old receipt tokens. A new authenticated association
// can carry the next heartbeat, append or snapshot without changing boot.
func (n *Node) Disconnect(peer uint64) error {
	if n.failed != nil {
		return n.failed
	}
	for seq, p := range n.pending {
		if p.peer == peer {
			delete(n.pending, seq)
			n.report(p, false)
		}
	}
	n.raw.ReportUnreachable(peer)
	return n.pump()
}

func (n *Node) report(p delivery, ok bool) {
	if !ok {
		n.raw.ReportUnreachable(p.peer)
	}
	if p.snapshot {
		s := raft.SnapshotFinish
		if !ok {
			s = raft.SnapshotFailure
		}
		n.raw.ReportSnapshot(p.peer, s)
	}
}

func (n *Node) emit(msg *pb.Message) error {
	b, err := proto.Marshal(msg)
	if err != nil {
		return err
	}
	n.seq++
	p := delivery{msg.GetTo(), n.ticks, msg.GetType() == pb.MsgSnap}
	if len(n.pending) >= 128*len(n.m.Members) || n.send(Outbound{n.seq, p.peer, 1, b}) != nil {
		n.report(p, false)
	} else if n.async {
		n.pending[n.seq] = p
	} else {
		n.report(p, true)
	}
	return nil
}

func (n *Node) pump() error {
	for n.raw.HasReady() {
		rd := n.raw.Ready()
		if err := n.consume(rd); err != nil {
			n.failed = err
			return err
		}
		n.raw.Advance(rd)
	}
	return nil
}

func (n *Node) consume(rd raft.Ready) error {
	// Stage a coherent suffix in private memory. Save atomically publishes
	// entries, HardState and snapshot before any dependent network effects.
	snap := !raft.IsEmptySnap(rd.Snapshot)
	if snap {
		if err := n.storage.ApplySnapshot(rd.Snapshot); err != nil {
			return err
		}
	}
	if err := n.storage.Append(rd.Entries); err != nil {
		return err
	}
	hs := !raft.IsEmptyHardState(rd.HardState)
	if hs {
		if err := n.storage.SetHardState(rd.HardState); err != nil {
			return err
		}
	}
	if snap || hs || len(rd.Entries) != 0 {
		if err := n.persist(); err != nil {
			return err
		}
	}
	if snap {
		if err := n.install(rd.Snapshot); err != nil {
			return err
		}
	}
	for _, e := range rd.CommittedEntries {
		if e.GetIndex() != n.view.Applied+1 {
			return ErrDisk
		}
		n.view.Applied++
		switch e.GetType() {
		case pb.EntryNormal:
			if len(e.Data) > 0 {
				c, err := ParseCommand(e.Data)
				if err != nil {
					return err
				}
				if n.view.apply(c) && c.Command == Switch {
					if n.staged.Config != c.NewConfig {
						return ErrDenied
					}
					n.m, n.staged = n.staged, Manifest{}
					n.boot = nil
				}
			}
		case pb.EntryConfChange:
			cc := new(pb.ConfChange)
			if err := proto.Unmarshal(e.Data, cc); err != nil {
				return err
			}
			n.conf = n.raw.ApplyConfChange(cc)
		case pb.EntryConfChangeV2:
			cc := new(pb.ConfChangeV2)
			if err := proto.Unmarshal(e.Data, cc); err != nil {
				return err
			}
			n.conf = n.raw.ApplyConfChange(cc)
		default:
			return ErrInvalid
		}
	}
	if len(rd.CommittedEntries) != 0 {
		b, err := n.view.MarshalBinary()
		if err != nil {
			return err
		}
		if _, err = n.storage.CreateSnapshot(n.view.Applied, n.conf, b); err != nil {
			return err
		}
		if err = n.persist(); err != nil {
			return err
		}
		// Retain an append window for connected replicas.
		first, _ := n.storage.FirstIndex()
		if n.view.Applied >= first+128 {
			if err = n.storage.Compact(n.view.Applied - 64); err != nil {
				return err
			}
		}
	}
	for _, r := range rd.ReadStates {
		n.complete(r)
	}
	for _, msg := range rd.Messages {
		if err := n.emit(msg); err != nil {
			return err
		}
	}
	return nil
}

// Avoid the default raft logger's OS-backed output and process exit.
type quiet struct{}

func (quiet) Debug(...any)              {}
func (quiet) Debugf(string, ...any)     {}
func (quiet) Info(...any)               {}
func (quiet) Infof(string, ...any)      {}
func (quiet) Warning(...any)            {}
func (quiet) Warningf(string, ...any)   {}
func (quiet) Error(...any)              {}
func (quiet) Errorf(string, ...any)     {}
func (quiet) Panic(a ...any)            { panic(fmt.Sprint(a...)) }
func (quiet) Panicf(s string, a ...any) { panic(fmt.Sprintf(s, a...)) }
func (quiet) Fatal(a ...any)            { panic(fmt.Sprint(a...)) }
func (quiet) Fatalf(s string, a ...any) { panic(fmt.Sprintf(s, a...)) }

// TransferLeadership starts a voluntary handoff only to a caught-up voter.
// Observe Leader and obtain fresh confirmation before assuming it completed.
func (n *Node) TransferLeadership(id uint64) error {
	if n.failed != nil {
		return n.failed
	}
	st := n.raw.Status()
	p, ok := st.Progress[id]
	if id == n.self || !ok || p.IsLearner || p.Match < n.view.Applied || !p.RecentActive {
		return ErrAgain
	}
	n.raw.TransferLeader(id)
	return n.pump()
}
