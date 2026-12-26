package remote

import (
	"context"
	"crypto/sha256"
	"fmt"
	"slices"
	"sync"
	"time"

	"glenda/services/management/control"
	"glenda/services/management/system/cluster"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
)

const schema = "glenda.ext4.OpenFile@1.0.0"

// Exercise owns one role in the planned transfer. No endpoint has a
// reference to another node's disk, vote, service or execution state.
type Exercise struct {
	evac           withdrawal
	views          bool
	handles        bool
	self           uint64
	disk           Volume
	logf           func(string, ...any)
	ep             *Endpoint
	init           sync.Mutex
	loaded         bool
	loadErr        error
	peers          [4]control.Peer
	mount, volume  control.Ref
	op             control.Op
	transfer       control.Transfer
	mu             sync.Mutex
	owner          *control.Owner
	phase          uint32
	sealed, ready  bool
	external       int
	transferring   bool
	block          []byte
	accepted, done chan struct{}
	transferred    chan struct{}
}

func NewExercise(self uint64, v Volume, logf func(string, ...any)) (*Exercise, error) {
	if self < 1 || self > 3 || v == nil {
		return nil, control.ErrInvalid
	}
	if logf == nil {
		logf = func(string, ...any) {}
	}
	x := &Exercise{self: self, disk: v, logf: logf, accepted: make(chan struct{}, 1), done: make(chan struct{}, 1), transferred: make(chan struct{})}
	ep, err := New(Config{Authorize: x.authorize})
	if err != nil {
		return nil, err
	}
	x.ep = ep
	return x, nil
}
func (x *Exercise) Attach(n *node.Node) { x.ep.Attach(n) }
func (x *Exercise) node() *node.Node    { return x.ep.node.Load() }

func (x *Exercise) ensure() error {
	x.init.Lock()
	defer x.init.Unlock()
	if x.loaded {
		return x.loadErr
	}
	n := x.node()
	if n == nil {
		return control.ErrAgain
	}
	status := n.Status()
	if !status.Valid || status.Normal != 2 {
		return control.ErrAgain
	}
	v := n.View()
	for id := uint64(1); id <= 3; id++ {
		p, ok := v.Lookup(id)
		if !ok || p.State != cluster.Allowed || p.Boot == 0 {
			return control.ErrAgain
		}
		if id != x.self {
			l := n.Association(id)
			if l == nil || l.Peer().Boot != p.Boot {
				return control.ErrAgain
			}
		} else if status.Boot != p.Boot {
			return control.ErrAgain
		}
		x.peers[id] = control.Peer{Node: id, Boot: p.Boot}
	}
	x.loaded = true
	x.loadErr = x.load(v)
	return x.loadErr
}

func (x *Exercise) load(v cluster.View) error {
	a, b, c := x.peers[1], x.peers[2], x.peers[3]
	x.mount = control.Ref{ID: control.ID{Issuer: a.Boot, Serial: 1}}
	x.volume = control.Ref{ID: control.ID{Issuer: c.Boot, Serial: 1}}
	x.op = control.Op{Epoch: a.Boot, Serial: namespace + 1}
	x.transfer = control.Transfer{From: a, To: b, NewGen: 8, Schema: x.fileSchema(), External: []control.Ref{x.volume}}
	d := &stable{meter: &x.ep.meter, v: x.disk, start: 8 << 20, slot: 4 << 20}
	prior, err := d.Load()
	if err != nil {
		return err
	}
	l := control.Local{Cluster: v.Cluster, Self: x.peers[x.self], Disk: d, Fresh: len(prior) == 0,
		Authorize: func(p control.Peer, q control.Request) bool {
			return q.Op == x.op && (p == a || p == b) && (q.Object == x.mount || q.Object == x.volume)
		},
		Admit: func(p control.Peer, q control.Request) bool {
			if !x.node().Status().Valid {
				return false
			}
			r, ok := x.node().View().Lookup(p.Node)
			return ok && p.Boot == r.Boot && r.State == cluster.Allowed
		}}
	if x.self == 3 {
		cfg := Config{Views: x.views, Local: l, Block: region{x.disk}, Size: DataBytes, Session: control.Session{Volume: x.volume, Generation: 40, Writer: a, Mount: x.mount, MountGen: 7}, Authorize: x.authorize, Ready: func(q control.Request, p control.Peer) bool {
			return q.Decision == control.Commit && q.Op == x.op && p == b && q.Transfer.Schema == x.fileSchema() && q.Transfer.From == a && q.Transfer.To == b
		}}
		x.ep.mu.Lock()
		defer x.ep.mu.Unlock()
		x.ep.cfg = cfg
		x.ep.volume, err = control.OpenVolume(l, cfg.Session, device{cfg})
	} else {
		x.owner, err = control.OpenOwner(l, x.mount, a, 7, x)
	}
	return err
}

func (x *Exercise) binding(id, gen uint64, readOnly bool) portal.Binding {
	p := x.peers[id]
	methods := []uint32{1, 2}
	if !readOnly {
		methods = []uint32{1, 2, 3, 4, 5}
	}
	return portal.Binding{
		Actor: portal.ID{Issuer: p.Boot, Serial: 1}, Partition: portal.ID{Issuer: x.peers[3].Boot, Serial: 2},
		Branch: portal.ID{Issuer: x.peers[3].Boot, Serial: 10*gen + id}, BranchGen: 1,
		Object: portal.Ref{ID: portal.ID(x.volume.ID)}, OwnerGen: gen, Protocol: Protocol, Methods: methods}
}
func (x *Exercise) authorize(peer portal.Peer, b portal.Binding, method uint32) bool {
	if x.evac.closed.Load() && (peer.Node == 1 || x.self == 1) {
		return false
	}
	if peer.Node < 1 || peer.Node > 3 || control.Peer(peer) != x.peers[peer.Node] {
		return false
	}
	id := x.self
	if id == 3 {
		id = peer.Node
	} else if peer.Node != 3 {
		return false
	}
	readOnly := len(b.Methods) == 2
	if method != 0 && !slices.Contains(b.Methods, method) {
		return false
	}
	if id == 1 && b.OwnerGen != 40 || id == 2 && b.OwnerGen != 42 && !(b.OwnerGen == 40 && readOnly) {
		return false
	}
	got, err := b.MarshalBinary()
	if err != nil {
		return false
	}
	expected := x.binding(id, b.OwnerGen, readOnly)
	if x.views && readOnly && id == 2 && b.Branch.Serial&viewBranch != 0 {
		expected.Branch.Serial |= viewBranch
	}
	want, _ := expected.MarshalBinary()
	return slices.Equal(got, want)
}

func controlOp(f portal.Frame) bool { return f.Kind == portal.Control && f.Op.Serial == namespace+1 }
func (x *Exercise) Configure(base portal.Config) portal.Config {
	out := x.ep.Configure(base)
	classify, handle, authorize := out.Classify, out.Handle, out.Authorize
	out.Classify = func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
		if isReview(f) {
			return portal.Progress
		}
		if controlOp(f) {
			switch f.Method {
			case 20, 21, 30, 31:
				return portal.New
			default:
				return portal.Progress
			}
		}
		if f.Kind == portal.Bulk && f.SID == 0 && f.Op.Serial == namespace+1 {
			return portal.New
		}
		return classify(p, l, f)
	}
	out.Handle = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		if ours(f) && x.ensure() != nil {
			return nil, -11
		}
		return handle(ctx, p, l, f)
	}
	out.Authorize = func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if t.Purpose == 4 && f.Op.Serial == namespace+1 {
			return x.self == 2 && x.ensure() == nil && p == portal.Peer(x.peers[1]) && f.Op == portal.Op(x.op) && t == x.rangeTransfer()
		}
		return authorize(p, f, t)
	}
	out.Command = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		if isReview(f) {
			return x.reviewCommand(p, f)
		}
		if !controlOp(f) {
			if base.Command != nil {
				return base.Command(ctx, p, l, f)
			}
			return nil, -5
		}
		if x.ensure() != nil {
			return nil, -11
		}
		q, err := control.ParseRequest(f.Method, control.Op(f.Op), f.Body)
		if err != nil || q.Op != x.op {
			return nil, -7
		}
		var b []byte
		if x.self == 3 {
			b, err = x.ep.Handle(control.Peer(p), q)
		} else {
			x.mu.Lock()
			b, err = x.owner.Handle(control.Peer(p), q)
			if err == nil && q.Method == 23 && q.Decision == control.Commit {
				select {
				case x.accepted <- struct{}{}:
				default:
				}
			}
			if err == nil && q.Method == 24 {
				select {
				case x.done <- struct{}{}:
				default:
				}
			}
			x.mu.Unlock()
		}
		if err == control.ErrAgain {
			return nil, -11
		}
		if err != nil {
			return nil, -5
		}
		return b, 0
	}
	return out
}

func (x *Exercise) wait(ctx context.Context, ready func() bool) error {
	for !ready() {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(50 * time.Millisecond):
		}
	}
	return nil
}
func (x *Exercise) start(ctx context.Context) error {
	var err error
	if e := x.wait(ctx, func() bool { err = x.ensure(); return err != control.ErrAgain }); e != nil {
		return e
	}
	return err
}

// A current majority on B does not imply that C has finished replacing
// all of its recovery links. Only an explicit pre-service AGAIN permits
// another bind. An unknown result is never a reason to create a new sid.
func (x *Exercise) bind(ctx context.Context, b portal.Binding) (*Client, error) {
	var c *Client
	var err error
	if e := x.wait(ctx, func() bool {
		c, err = x.ep.Bind(ctx, 3, b)
		return !isAgain(err)
	}); e != nil {
		return nil, e
	}
	return c, err
}

func (x *Exercise) ReadInput(ctx context.Context) ([]byte, error) {
	if x.self != 2 {
		return nil, control.ErrDenied
	}
	if err := x.start(ctx); err != nil {
		return nil, err
	}
	for _, gen := range []uint64{40, 42} {
		c, err := x.bind(ctx, x.binding(2, gen, true))
		if err == portal.RemoteError(-5) {
			continue
		}
		if err != nil {
			return nil, err
		}
		defer c.Close()
		return c.ReadInput()
	}
	return nil, control.ErrDenied
}

func (x *Exercise) rpc(ctx context.Context, to uint64, q control.Request) (control.State, error) {
	data, err := x.command(ctx, to, q)
	if err != nil {
		return control.State{}, fmt.Errorf("CONTROL method=%d to=%d: %w", q.Method, to, err)
	}
	return control.ParseState(data)
}
func (x *Exercise) Run(ctx context.Context) error {
	t := time.Now()
	defer func() { x.ep.meter.elapsed.Store(uint64(time.Since(t))); x.report() }()
	if err := x.start(ctx); err != nil {
		return err
	}
	switch x.self {
	case 1:
		return x.source(ctx)
	case 2:
		return x.target(ctx)
	default:
		err := x.wait(ctx, func() bool { s, e := x.ep.Current(); return e == nil && s.Writer == x.peers[2] && s.Generation == 42 })
		if err == nil {
			x.logf("GLENDA:HANDOFF C writer=B volume=42 mount=8")
		}
		return err
	}
}

// ObjectIO callbacks are invoked serially by the responsibility owner.
func (x *Exercise) Prepare(q control.Request) bool {
	t := q.Transfer
	return t.Schema == x.fileSchema() && t.From == x.peers[1] && t.To == x.peers[2] && slices.Equal(t.External, []control.Ref{x.volume})
}
func (x *Exercise) rangeTransfer() portal.Transfer {
	return portal.Transfer{Purpose: 4, Mode: 1, Bytes: x.fileBytes(), Context: portal.ID{Issuer: x.op.Epoch, Serial: x.op.Serial}}
}
func (x *Exercise) Block(p control.Peer, q control.Request) ([]byte, error) {
	a := x.node().Association(p.Node)
	if a == nil || a.Peer() != portal.Peer(p) {
		return nil, control.ErrDenied
	}
	t := portal.Token(q.Data)
	b, err := a.Take(t, portal.Frame{Internal: true, Op: portal.Op(x.op)}, x.rangeTransfer())
	if err != nil {
		return nil, err
	}
	x.block = slices.Clone(b)
	return x.block, a.Finish(t)
}
func (x *Exercise) Validate(t control.Transfer, blocks [][]byte) bool {
	return t.Schema == x.fileSchema() && len(blocks) == 1 && x.fileRecord(blocks[0])
}
func (x *Exercise) Quiesce(r control.Ref, g uint64) error {
	if !x.sealed {
		return control.ErrAgain
	}
	return nil
}
func (x *Exercise) External(q control.Request, r control.Ref, phase uint32) bool {
	return r == x.volume && x.phase == phase
}
func (x *Exercise) Ready(q control.Request, blocks [][]byte) bool {
	return x.ready && (x.self == 1 || len(blocks) == 1 && sha256.Sum256(blocks[0]) == q.Digest)
}

// OpenBlocks opens C's current volume for another local service. A must
// release all such clients before the final snapshot. B's generation 40
// access is read-only. Its write path opens after the committed handoff.
// A caller owns the returned client's Close and keeps ctx alive until then.
func (x *Exercise) OpenBlocks(ctx context.Context, readOnly bool) (*Client, error) {
	return x.openBlocks(ctx, readOnly, false)
}

func (x *Exercise) openBlocks(ctx context.Context, readOnly, view bool) (*Client, error) {
	if x.self == 3 {
		return nil, control.ErrDenied
	}
	if err := x.start(ctx); err != nil {
		return nil, err
	}
	x.mu.Lock()
	gen := uint64(40)
	if x.self == 1 {
		if x.transferring || !x.owner.Serving(7) || x.evac.closed.Load() {
			x.mu.Unlock()
			return nil, control.ErrDenied
		}
	} else if x.owner.Serving(8) {
		gen = 42
	} else if !readOnly {
		x.mu.Unlock()
		return nil, control.ErrDenied
	}
	x.external++
	x.mu.Unlock()
	release := func() { x.mu.Lock(); x.external--; x.mu.Unlock() }
	binding := x.binding(x.self, gen, readOnly)
	if view {
		binding.Branch.Serial |= viewBranch
	}
	c, err := x.bind(ctx, binding)
	if err != nil {
		release()
		return nil, err
	}
	if view {
		c.cache = &readCache{pages: make(map[int64][]byte), stats: CacheStats{Generation: gen}}
	}
	c.released = release
	return c, nil
}

// WaitTransferred waits on B for its own activation and checks the live
// grant at C. Run continues independently through A's disconnection.
func (x *Exercise) WaitTransferred(ctx context.Context) error {
	if x.self != 2 {
		return control.ErrDenied
	}
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-x.transferred:
	}
	x.mu.Lock()
	active := x.ready && x.owner.Serving(8)
	x.mu.Unlock()
	if !active {
		return control.ErrDenied
	}
	current, e := x.rpc(ctx, 3, control.Request{Method: 7, Op: x.op, Expected: 41, Object: x.volume, Family: control.Storage})
	if e != nil {
		return e
	}
	if current.Generation != 42 || current.Phase != control.Active || current.Peer != x.peers[2] {
		return control.ErrDenied
	}
	return nil
}
