package nginx

import (
	"bytes"
	"context"
	"fmt"
	"glenda/services/management/control"
	w "glenda/services/management/wait"
	"glenda/services/network/portal"
	"io"
	"io/fs"
	"time"
)

// During the evacuation trial limit the initial connection's transmit
// credit. Other connections keep their own capacity. The provider reports
// real TCP pressure separately; no unsubmitted prefix is ever counted.
const initialCredit = 64 << 10

type pressure struct {
	first  *descriptor
	second uint64
}

func (d *descriptor) limited() bool { return d.capped && (d.frozen || d.sent >= initialCredit) }
func (a *authority) onAccept(d *descriptor) {
	if !a.evacuating {
		return
	}
	if a.pressure.first == nil {
		a.pressure.first = d
		d.capped = true
		a.cfg.Log("GLENDA:WEB flow tcp=%d object=%d credit=%d", d.id, d.object, initialCredit)
	}
}

// The libc-only exercise must transfer both an existing condition wait
// and an existing epoll wait. The second TCP close alone can precede
// submission of the epoll request. Observe registration under the same
// lock order as readyStep, before asking the source to stop.
func (a *authority) libcWaiting() bool {
	reg := &a.waits
	reg.mu.Lock()
	defer reg.mu.Unlock()
	pending := func(p *waitPort, protocol w.Protocol, method uint16) bool {
		if p == nil || p.ticket == nil || p.route.At.Node != 1 || p.command.Protocol != protocol || p.command.Method != method {
			return false
		}
		_, done := p.ticket.Query()
		// A saved Ready batch can still be owned by the suspended
		// dispatcher. ACK is the release point for the private slot.
		return !done || (protocol == w.Ready || protocol == w.Pipe) && p.claim != 0
	}
	ready := reg.ports[a.cfg.Worker]
	mixed := pending(ready, w.Ready, 1)
	claimed := pending(ready, w.Pipe, 1) && ready.claim != 0
	if (!claimed && !mixed && !pending(ready, w.Ready, 3)) || !pending(reg.ports[a.cfg.Worker+2], w.Word, 1) {
		return false
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	ep := a.fds[uint32(ready.command.FD)]
	first := a.pressure.first
	if first == nil || !first.limited() {
		return false
	}
	if claimed {
		_, done := ready.ticket.Query()
		return done && ready.input != nil && ready.input.kind == pipe && ready.input.end.owner == a.cfg.Worker
	}
	if mixed {
		if _, done := ready.ticket.Query(); done {
			return false
		}
		var local, remote bool
		for fd, src := range ready.levels {
			if src.ask&1 == 0 {
				continue
			}
			local = local || fd < FirstFD && src.logical != 0
			remote = remote || fd >= FirstFD && src.description == first
		}
		return local && remote
	}
	if ep == nil || ep.kind != epoll {
		return false
	}
	for key, item := range ep.watches {
		if key.open == first && item.mask&(1|4) != 0 && !item.disabled {
			return true
		}
	}
	return false
}

func (a *authority) condition() (uint64, uint64, bool) {
	a.mu.Lock()
	defer a.mu.Unlock()
	first := a.pressure.first
	if a.uncertain.Load() || first == nil || a.pressure.second == 0 || first.sent < 4096 || !first.capped {
		return 0, 0, false
	}
	for _, d := range a.fds {
		if d == first {
			d.frozen = true
			return d.id, d.sent, true
		}
	}
	return 0, 0, false
}
func (a *authority) release() error {
	a.mu.Lock()
	defer a.mu.Unlock()
	first := a.pressure.first
	if a.uncertain.Load() || first == nil || !first.capped || !first.frozen {
		return control.ErrDenied
	}
	for _, d := range a.fds {
		if d == first {
			first.capped, first.frozen = false, false
			first.edge++
			a.cfg.Log("GLENDA:WEB released tcp=%d object=%d submitted=%d peer=A-disconnected", d.id, d.object, d.sent)
			return nil
		}
	}
	return control.ErrDenied
}

type MountChange func(ctx context.Context, released func() error) (fs.FS, error)

func (x *Movement) OnTransfer(fn MountChange) { x.transferVolume = fn }
func (x *Movement) signal(ctx context.Context, stage uint64) error {
	cfg := x.s.cfg
	a := x.s.network.Association(3 - cfg.Local)
	if a == nil || a.RecoveryOnly() || !cfg.Admit() {
		return portal.ErrClosed
	}
	src, dst := a.Self(), a.Peer()
	if cfg.Local == 1 {
		src, dst = dst, src
	}
	id := portal.ID{Issuer: src.Boot, Serial: planSerial + stage}
	f := portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op{Epoch: id.Issuer, Serial: id.Serial}, Remaining: portal.Unlimited}
	body := le.AppendUint64(le.AppendUint64(le.AppendUint64(bytes.Clone(x.app[:]), src.Boot), dst.Boot), stage)
	t := portal.Transfer{Purpose: 4, Mode: 1, Bytes: uint64(len(body)), Context: id}
	if cfg.Local == 2 {
		_, e := a.Copy(ctx, f, t, body)
		return e
	}
	for {
		tok, p, e := a.TakeSealed(f, t)
		if e == nil {
			same := bytes.Equal(p, body)
			if e = a.Finish(tok); e != nil {
				return e
			}
			if !same {
				return control.ErrDenied
			}
			return nil
		}
		if e != portal.ErrDenied || x.s.link(src) != a {
			return e
		}
		if e = delay(ctx, 10*time.Millisecond); e != nil {
			return e
		}
	}
}
func isSignal(f portal.Frame) bool {
	return f.Kind == portal.Bulk && f.Internal && f.SID == 0 && f.Op.Serial > planSerial && f.Op.Serial <= planSerial+2
}

func (x *Movement) WatchLibc(ctx context.Context) error {
	if x.mode != 12 || !x.ready.Load() {
		return control.ErrDenied
	}
	if x.s.cfg.Local == 2 {
		watch, cancel := context.WithTimeout(ctx, 30*time.Second)
		defer cancel()
		for !x.s.authority.libcWaiting() {
			if e := delay(watch, 10*time.Millisecond); e != nil {
				return fmt.Errorf("pending libc waits: %w", e)
			}
		}
		if e := watch.Err(); e != nil {
			return e
		}
		reg := &x.s.authority.waits
		reg.mu.Lock()
		p := reg.ports[x.s.cfg.Worker]
		saved := p != nil && p.command.Protocol == w.Pipe && p.claim != 0
		reg.mu.Unlock()
		if saved {
			x.s.cfg.Log("GLENDA:WEB libc saved pipe and pending word")
		} else {
			x.s.cfg.Log("GLENDA:WEB libc pending ready and word")
		}
	}
	return x.Watch(ctx)
}

// Watch only requests a drain. The execution service must produce its
// independent EventDrained after reaching the approved continuations.
func (x *Movement) Watch(ctx context.Context) error {
	if x.mode != 12 || !x.ready.Load() {
		return control.ErrDenied
	}
	if x.s.cfg.Local == 2 {
		for {
			tcp, sent, ok := x.s.authority.condition()
			if ok {
				x.s.cfg.Log("GLENDA:WEB pending tcp=%d submitted=%d concurrent=closed", tcp, sent)
				break
			}
			if e := delay(ctx, 10*time.Millisecond); e != nil {
				return e
			}
		}
	}
	if e := x.signal(ctx, 1); e != nil {
		return e
	}
	if x.s.cfg.Local == 1 {
		// A drain request must not split the two publications of a map.
		// Subsequent syscalls can finish before each carrier's safe point.
		x.growth.Lock()
		defer x.growth.Unlock()
		return x.local.Drain()
	}
	return x.Evacuate(ctx)
}
func (x *Movement) Evacuate(ctx context.Context) error {
	if x.mode != 12 || !x.ready.Load() || !x.draining.CompareAndSwap(false, true) {
		return control.ErrDenied
	}
	if e := x.syncState(ctx, 5); e != nil {
		return fmt.Errorf("control stage 5: %w", e)
	}
	for _, tid := range []uint64{5, 3, 2} {
		if e := x.moves[tid].Run(ctx); e != nil {
			return fmt.Errorf("evacuation tid=%d: %w", tid, e)
		}
		x.s.cfg.Log("GLENDA:WEB moved node=%d tid=%d run=2", x.s.cfg.Local, tid)
	}
	x.finished.Store(true)
	return nil
}
func (x *Movement) handOff(ctx context.Context) error {
	if x.transferVolume == nil {
		return control.ErrDenied
	}
	released := func() error { return x.signal(ctx, 2) }
	if x.s.cfg.Local == 1 {
		if e := released(); e != nil {
			return e
		}
		_, e := x.transferVolume(ctx, nil)
		return e
	}
	a := &x.s.authority
	a.mu.Lock()
	defer a.mu.Unlock()
	opened := map[*descriptor]bool{}
	for _, d := range a.fds {
		if d.kind != file || opened[d] {
			continue
		}
		opened[d] = true
		if d.handle != nil {
			if e := d.handle.Close(); e != nil {
				return e
			}
			d.handle = nil
		}
	}
	if c, ok := a.fs.(io.Closer); ok {
		if e := c.Close(); e != nil {
			return e
		}
	}
	a.fs = nil
	root, e := x.transferVolume(ctx, released)
	if e != nil {
		return e
	}
	if root == nil {
		return control.ErrDenied
	}
	a.fs = root
	for d := range opened {
		f, e := a.open(d.path)
		if e != nil {
			return e
		}
		if f.inode != d.inode || f.info.Mode() != d.info.Mode() || f.info.Size() != d.info.Size() || !f.info.ModTime().Equal(d.info.ModTime()) {
			if f.handle != nil {
				f.handle.Close()
			}
			return control.ErrDenied
		}
		d.info, d.handle = f.info, f.handle
		a.cfg.Log("GLENDA:WEB remount object=%d inode=%d offset=%d", d.object, d.inode, d.offset)
	}
	return nil
}
func (x *Movement) Release() error {
	if !x.finished.Load() || x.s.cfg.Local != 2 || x.s.network.Association(1) != nil || !x.s.cfg.Admit() {
		return control.ErrDenied
	}
	return x.s.authority.release()
}
func (x *Movement) CloseGate(source control.Peer, gate uint64) error {
	if source.Node != 1 || source.Boot == 0 || gate != source.Boot || x.s.cfg.Peer(1) != source.Boot {
		return control.ErrDenied
	}
	x.s.closed.Store(true)
	return nil
}
func (x *Movement) Inventory(source control.Peer, gate uint64) (uint64, []control.Blocker, error) {
	if !x.s.closed.Load() || source.Node != 1 || source.Boot != gate || gate == 0 {
		return 0, nil, control.ErrDenied
	}
	if !x.finished.Load() || x.s.authority.uncertain.Load() {
		return 1, []control.Blocker{{Object: ref(2, 3), Owner: source, Family: control.Branch, Generation: 1, Reason: control.Participants}}, nil
	}
	if x.s.cfg.Local == 2 {
		for tid := 2; tid <= 5; tid++ {
			r := &x.s.authority.routes[tid]
			r.mu.Lock()
			ok := r.committed && r.plan.From == source
			r.mu.Unlock()
			if !ok {
				return 0, nil, control.ErrAgain
			}
		}
	}
	return 2, nil, nil
}
