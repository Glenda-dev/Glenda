package control

import (
	"crypto/sha256"
	"encoding/json"
)

// Disk belongs to one local service and responsibility. A successful Save
// means an entire replacement generation is stable, including the selector.
// On interrupted replacement Load must yield the last complete generation.
type Disk interface {
	Load() ([]byte, error)
	Save([]byte) error
}

// Local callbacks consult trusted service facts via existing local IPC.
// Authorize checks the authenticated sender's actual role, object, generation
// and participants. Admit checks local majority freshness, current peer boots
// and dependency registration under the evacuation gate at the point of use.
// Neither callback may reenter the same service.
type Local struct {
	Cluster   [16]byte
	Self      Peer
	Disk      Disk
	Fresh     bool
	Authorize func(Peer, Request) bool
	Admit     func(Peer, Request) bool
}

// Each instance has a distinct stable area. There is no shared commit record.
type journal[T any] struct {
	Local
	tag    string
	root   Ref
	seq    uint64
	v      T
	failed bool
}

func open[T any](l Local, tag string, root Ref, initial T) (*journal[T], error) {
	if !l.Self.Valid() || l.Cluster == ([16]byte{}) || l.Disk == nil || l.Authorize == nil || l.Admit == nil || !root.ID.Valid() {
		return nil, ErrInvalid
	}
	j := &journal[T]{Local: l, tag: tag, root: root}
	b, err := l.Disk.Load()
	if err != nil || l.Fresh != (len(b) == 0) {
		return nil, ErrDisk
	}
	if l.Fresh {
		if err = j.save(initial); err != nil {
			return nil, err
		}
		return j, nil
	}
	h := j.header()
	if len(b) < len(h)+40 || string(b[:len(h)]) != string(h) || sha256.Sum256(b[:len(b)-32]) != Digest(b[len(b)-32:]) {
		return nil, ErrDisk
	}
	j.seq = le.Uint64(b[len(h):])
	if j.seq == 0 || json.Unmarshal(b[len(h)+8:len(b)-32], &j.v) != nil {
		return nil, ErrDisk
	}
	return j, nil
}
func (j *journal[T]) header() encoder {
	b := encoder("GCS1")
	b = append(b, j.Cluster[:]...)
	b.u64(j.Self.Node)
	b.str(j.tag)
	b.ref(j.root)
	return b
}
func (j *journal[T]) save(v T) error {
	if j.failed || j.seq == ^uint64(0) {
		return ErrDisk
	}
	data, err := json.Marshal(v)
	if err != nil {
		return ErrInvalid
	}
	b := j.header()
	b.u64(j.seq + 1)
	b = append(b, data...)
	b.hash(sha256.Sum256(b))
	if j.Disk.Save(b) != nil {
		j.failed = true
		return ErrDisk
	}
	// Sever all aliases to caller-owned slices after committing.
	var next T
	if json.Unmarshal(data, &next) != nil {
		j.failed = true
		return ErrDisk
	}
	j.v = next
	j.seq++
	return nil
}
func (j *journal[T]) check(peer Peer, q Request) error {
	if j.failed {
		return ErrDisk
	}
	if !peer.Valid() || q.Object != j.root {
		return ErrDenied
	}
	if _, err := q.MarshalBinary(); err != nil {
		return err
	}
	if !j.Authorize(peer, q) {
		return ErrDenied
	}
	return nil
}
func (j *journal[T]) allow(peer Peer, q Request) bool {
	return !j.failed && j.Admit(peer, q)
}

func same(a, b Request) bool {
	if a.Method != b.Method || a.Op != b.Op {
		return false
	}
	x, err := a.MarshalBinary()
	if err != nil {
		return false
	}
	y, err := b.MarshalBinary()
	return err == nil && string(x) == string(y)
}
func saved[T any](j *journal[T], v T, s State) (State, error) {
	if err := j.save(v); err != nil {
		return State{}, err
	}
	return s, nil
}

type Endpoint interface {
	Handle(peer Peer, q Request) ([]byte, error)
}

func Dispatch(e Endpoint, peer Peer, method uint32, op Op, body []byte) ([]byte, error) {
	q, err := ParseRequest(method, op, body)
	if err != nil {
		return nil, err
	}
	return e.Handle(peer, q)
}
func reply(s State, err error) ([]byte, error) {
	if err != nil {
		return nil, err
	}
	return s.Bytes(), nil
}

// LocalStore is a single service-owned durable record. Values must encode
// losslessly as JSON. Callers serialize updates on the service owner loop.
type LocalStore[T any] struct{ j *journal[T] }

func OpenStore[T any](l Local, kind string, root Ref, initial T) (*LocalStore[T], error) {
	if len(kind) == 0 || len(kind) > 1024 {
		return nil, ErrInvalid
	}
	j, err := open(l, "local/"+kind, root, initial)
	if err != nil {
		return nil, err
	}
	return &LocalStore[T]{j}, nil
}
func (s *LocalStore[T]) Load() (T, error) {
	var v T
	if s.j.failed {
		return v, ErrDisk
	}
	b, err := json.Marshal(s.j.v)
	if err != nil {
		return v, err
	}
	err = json.Unmarshal(b, &v)
	return v, err
}
func (s *LocalStore[T]) Save(v T) error { return s.j.save(v) }
