package cluster

import (
	"crypto/sha256"
	"encoding/json"
	"go.etcd.io/raft/v3"
	pb "go.etcd.io/raft/v3/raftpb"
	"google.golang.org/protobuf/proto"
)

// GCD1 is private to the local stable area. The protobuf envelope here is
// never accepted as a network RPC. Whole-generation replacement truncates
// conflicting suffixes without a separate transaction log.
func (n *Node) persist() error {
	hs, _, err := n.storage.InitialState()
	if err != nil {
		return err
	}
	snap, err := n.storage.Snapshot()
	if err != nil {
		return err
	}
	last, err := n.storage.LastIndex()
	if err != nil {
		return err
	}
	first := snap.GetMetadata().GetIndex() + 1
	var entries []*pb.Entry
	if first <= last {
		entries, err = n.storage.Entries(first, last+1, ^uint64(0))
		if err != nil {
			return err
		}
	}
	env := &pb.Message{Entries: entries, Term: new(hs.GetTerm()), Vote: new(hs.GetVote()), Commit: new(hs.GetCommit()), Snapshot: snap}
	data, err := proto.Marshal(env)
	if err != nil {
		return err
	}
	b := le.AppendUint64([]byte("GCD1"), n.self)
	digest := n.m.Digest()
	b = append(b, digest[:]...)
	b = le.AppendUint32(b, uint32(len(n.boot)))
	b = append(b, n.boot...)
	var staged []byte
	if n.staged.Config != 0 {
		staged, err = json.Marshal(n.staged)
		if err != nil {
			return err
		}
	}
	b = le.AppendUint64(b, uint64(len(staged)))
	b = append(b, staged...)
	b = append(b, data...)
	sum := sha256.Sum256(b)
	if err = n.disk.Save(append(b, sum[:]...)); err != nil {
		n.failed = ErrDisk
		return ErrDisk
	}
	return nil
}

func (n *Node) restore(b []byte) error {
	if len(b) < 88 || string(b[:4]) != "GCD1" || le.Uint64(b[4:]) != n.self || [32]byte(b[12:44]) != n.m.Digest() || [32]byte(b[len(b)-32:]) != sha256.Sum256(b[:len(b)-32]) {
		return ErrDisk
	}
	bl := int(le.Uint32(b[44:]))
	b = b[48 : len(b)-32]
	if bl != 0 && bl != 40 || len(b) < bl+8 {
		return ErrDisk
	}
	n.boot = append([]byte(nil), b[:bl]...)
	sl := le.Uint64(b[bl:])
	b = b[bl+8:]
	if sl > uint64(len(b)) {
		return ErrDisk
	}
	if sl != 0 {
		var m Manifest
		if json.Unmarshal(b[:sl], &m) != nil || n.stage(m) != nil {
			return ErrDisk
		}
	}
	env := new(pb.Message)
	if proto.Unmarshal(b[sl:], env) != nil {
		return ErrDisk
	}
	if !raft.IsEmptySnap(env.Snapshot) {
		if n.install(env.Snapshot) != nil || n.storage.ApplySnapshot(env.Snapshot) != nil {
			return ErrDisk
		}
	}
	index := n.view.Applied
	term := env.Snapshot.GetMetadata().GetTerm()
	for _, e := range env.Entries {
		if e.GetIndex() != index+1 || e.GetTerm() < term || e.GetTerm() == 0 {
			return ErrDisk
		}
		index, term = e.GetIndex(), e.GetTerm()
	}
	if env.GetCommit() < n.view.Applied || env.GetCommit() > index || term > env.GetTerm() {
		return ErrDisk
	}
	if err := n.storage.Append(env.Entries); err != nil {
		return ErrDisk
	}
	return n.storage.SetHardState(&pb.HardState{Term: env.Term, Vote: env.Vote, Commit: env.Commit})
}

func (n *Node) validateSnapshot(s *pb.Snapshot) (View, error) {
	v, err := ParseView(s.GetData())
	meta := s.GetMetadata()
	cs := meta.GetConfState()
	if err != nil || meta.GetIndex() == 0 || meta.GetIndex() != v.Applied || meta.GetTerm() == 0 || len(cs.GetVoters()) == 0 || v.Cluster != n.m.Cluster {
		return View{}, ErrInvalid
	}
	m := n.m
	if v.Config != m.Config {
		if v.Config != n.staged.Config {
			return View{}, ErrDenied
		}
		m = n.staged
	}
	for _, r := range v.Members {
		if _, ok := m.member(r.Node); !ok {
			return View{}, ErrDenied
		}
	}
	for _, list := range [][]uint64{cs.Voters, cs.Learners, cs.VotersOutgoing, cs.LearnersNext} {
		seen := map[uint64]bool{}
		for _, id := range list {
			if r, ok := v.Lookup(id); !ok || r.State == Retired || seen[id] {
				return View{}, ErrInvalid
			}
			seen[id] = true
		}
	}
	return v, nil
}

func (n *Node) install(s *pb.Snapshot) error {
	v, err := n.validateSnapshot(s)
	if err != nil {
		return err
	}
	if v.Config != n.m.Config {
		n.m, n.staged = n.staged, Manifest{}
		n.boot = nil
	}
	n.view = v
	n.conf = s.Metadata.ConfState
	return nil
}

// BeginBoot persists a cold-start request before exposing it to the caller.
// Reuse the same nonce for this cold boot, including after a lost reply.
func (n *Node) BeginBoot(nonce ID) ([]byte, error) {
	if n.failed != nil {
		return nil, n.failed
	}
	if nonce == (ID{}) {
		return nil, ErrInvalid
	}
	if len(n.boot) == 40 && ID(n.boot[16:32]) == nonce {
		return append([]byte(nil), n.boot...), nil
	}
	r, ok := n.view.Lookup(n.self)
	if !ok || r.State != Allowed {
		return nil, ErrDenied
	}
	expected := r.Boot
	if nonce == r.Nonce {
		expected = r.PreviousBoot
	}
	b := le.AppendUint64(nil, n.self)
	b = le.AppendUint64(b, expected)
	b = append(b, nonce[:]...)
	n.boot = le.AppendUint64(b, n.view.Config)
	if err := n.persist(); err != nil {
		return nil, err
	}
	return append([]byte(nil), n.boot...), nil
}
