//go:build glenda

package main

import (
	"context"
	"encoding/binary"
	"fmt"
	"sync"
	"time"

	"glenda/runtime/gonative/platform"
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
)

const (
	waitSubmit  = ^uint64(1)
	waitDeliver = ^uint64(2)
	waitSeal    = ^uint64(3)
	waitQuery   = ^uint64(4)
	firstWord   = 0x3000008
)

type waitRequest struct{ Kind, Method, TID, Address, Observed, Expected, Budget, Serial uint64 }
type waitRecord struct {
	Grant     m.SingleWait
	Remaining uint64
}
type waitReply struct {
	Value   uint64
	State   uint64
	Records [2]waitRecord
}
type waitReceipt struct {
	request waitRequest
	reply   waitReply
}
type wordOwner struct {
	mu         sync.Mutex
	generation uint64
	queues     *m.WordQueues
	receipts   map[uint64]waitReceipt
	rows       [4]m.SingleWait
	expires    [4]time.Time
	cuts       [2]m.SingleCut
	sealed     bool
	receipt    waitReply
}

// The Linux slot stays on B while the actual comparison, timeout and
// wake decision belong to the active owner. Never infer handoff from EOF.
type waitTrial struct {
	owner    wordOwner
	pending  [4]waitRequest
	deadline [4]time.Time
	prepared waitReply
	local    bool
}

func waitIndex(a uint64) (int, error) {
	if a < firstWord || a >= firstWord+16 || a&3 != 0 {
		return 0, control.ErrDenied
	}
	return int((a - firstWord) / 4), nil
}
func (p *personaProgram) grant(r waitRequest) m.SingleWait {
	self := m.Peer{Node: p.id, Boot: p.n.Status().Boot}
	peer := p.link.Peer()
	other := m.Peer{Node: peer.Node, Boot: peer.Boot}
	if self.Node == 2 {
		self, other = other, self
	}
	base := m.Ref{ID: m.ID{Issuer: other.Boot, Serial: linuxSID}}
	key := m.Key{Scope: 2, Base: base, Position: r.Address - 0x3000000}
	return m.SingleWait{Transfer: m.Op{Epoch: self.Boot, Serial: 0x5700000000000000 + r.Serial}, From: self, To: other, Registration: m.Registration{
		Waiter: m.Waiter{Wait: m.Ref{ID: m.ID{Issuer: other.Boot, Serial: linuxSID + r.Serial}, Sub: r.TID}, Operation: m.Op{Epoch: other.Boot, Serial: 0x5600000000000000 + r.Serial}, Generation: r.Serial},
		Key:    key, Version: 1, Expected: uint32(r.Expected), Deadline: r.Budget,
	}}
}
func (o *wordOwner) init(generation uint64) {
	o.queues = m.NewWordQueues(32)
	o.generation = generation
	o.receipts = make(map[uint64]waitReceipt)
}
func (o *wordOwner) arm(i int, g m.SingleWait, expiry time.Time) {
	o.rows[i], o.expires[i] = g, expiry
	go func() {
		time.Sleep(time.Until(expiry))
		o.mu.Lock()
		defer o.mu.Unlock()
		if !o.sealed {
			_, _ = o.state(i)
		}
	}()
}
func (o *wordOwner) state(i int) (m.Outcome, error) {
	r := o.rows[i].Registration
	if r.Generation == 0 {
		return m.Pending, nil
	}
	want := m.Pending
	if !time.Now().Before(o.expires[i]) {
		want = m.Expired
	}
	result, key, err := o.queues.Settle(r.Waiter, want)
	if err != nil || key != r.Key {
		return 0, control.ErrDenied
	}
	return result, nil
}
func (o *wordOwner) freeze() (waitReply, error) {
	if o.sealed {
		return o.receipt, nil
	}
	var result waitReply
	for j := range result.Records {
		i := j + 2
		g := o.rows[i]
		if state, e := o.state(i); e != nil || state != m.Waiting {
			return waitReply{}, fmt.Errorf("cannot freeze key=%d state=%d: %v", i, state, e)
		}
		record, e := o.cuts[j].SealSingle(o.queues, g)
		if e != nil {
			return waitReply{}, e
		}
		if _, _, e = o.queues.Settle(g.Registration.Waiter, m.Expired); e == nil {
			return waitReply{}, control.ErrDenied
		}
		remaining := time.Until(o.expires[i])
		if remaining <= 0 {
			return waitReply{}, control.ErrAgain
		}
		result.Records[j] = waitRecord{record, uint64(remaining)}
		logf("GLENDA:WAIT sealed key=%d op=%d remaining=%d old-expiry=denied", i, g.Registration.Generation, remaining)
	}
	o.sealed = true
	o.receipt = result
	return result, nil
}
func (p *personaProgram) decide(r waitRequest) (waitReply, error) {
	o := &p.trial.owner
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.queues == nil {
		if p.id != 1 {
			return waitReply{}, control.ErrDenied
		}
		o.init(1)
	}
	if r.Kind == waitSeal && p.id == 1 {
		return o.freeze()
	}
	i, e := waitIndex(r.Address)
	if e != nil || r.Serial == 0 || r.Serial > 1024 || o.sealed {
		return waitReply{}, control.ErrDenied
	}
	if r.Kind == waitQuery {
		if o.rows[i].Registration.Generation != r.Serial {
			return waitReply{}, control.ErrDenied
		}
		state, err := o.state(i)
		return waitReply{State: uint64(state)}, err
	}
	if old, ok := o.receipts[r.Serial]; ok {
		if old.request != r {
			return waitReply{}, control.ErrDenied
		}
		return old.reply, nil
	}
	if r.Kind != waitSubmit || r.Expected != 1 {
		return waitReply{}, control.ErrDenied
	}
	var result waitReply
	switch r.Method {
	case 0:
		if p.id != 1 || r.TID <= 1 || r.Budget == 0 || r.Budget > 181e9 || r.Observed > 1<<32-1 || o.rows[i].Registration.Generation != 0 {
			return result, control.ErrDenied
		}
		g := p.grant(r)
		reg := g.Registration
		if e = o.queues.Register(reg.Key, 1); e != nil {
			return result, e
		}
		if got, err := o.queues.Begin(reg); err != nil || got != m.Pending {
			return result, control.ErrDenied
		}
		state, err := o.queues.Complete(reg, uint32(r.Observed))
		if err != nil {
			return result, err
		}
		if state == m.Mismatch {
			result.Value = ^uint64(10)
		} else if state == m.Waiting {
			o.arm(i, g, time.Now().Add(time.Duration(r.Budget)))
			logf("GLENDA:WAIT admitted key=%d op=%d tid=%d budget=%d", i, r.Serial, r.TID, r.Budget)
		} else {
			return result, control.ErrDenied
		}
		result.State = uint64(state)
	case 1:
		if r.TID != 1 || r.Budget != 0 {
			return result, control.ErrDenied
		}
		reg := o.rows[i].Registration
		if reg.Generation == 0 {
			// The child's ready store precedes WAIT. Its parent may
			// legitimately wake an empty source queue before admission.
			if p.id != 1 || i != 0 {
				return result, control.ErrDenied
			}
			logf("GLENDA:WAIT empty owner=1 key=0 op=%d count=0", r.Serial)
		} else {
			if _, e = o.state(i); e != nil {
				return result, e
			}
			op := m.Op{Epoch: reg.Operation.Epoch, Serial: 0x5600000000000000 + r.Serial}
			n, err := o.queues.Wake(op, reg.Key, o.generation, 1)
			if err != nil {
				return result, err
			}
			state, err := o.state(i)
			if err != nil {
				return result, err
			}
			if n == 1 {
				// A late timer for this same registration cannot overwrite
				// the wake, even if it arrives before Linux takes the result.
				if late, _, err := o.queues.Settle(reg.Waiter, m.Expired); err != nil || late != m.Woken {
					return result, control.ErrDenied
				}
			}
			result.Value, result.State = uint64(n), uint64(state)
			logf("GLENDA:WAIT wake owner=%d key=%d wait=%d op=%d count=%d state=%d", p.id, i, reg.Generation, r.Serial, n, state)
		}
	default:
		return result, control.ErrDenied
	}
	o.receipts[r.Serial] = waitReceipt{r, result}
	return result, nil
}
func waitRequestOf(pkt *platform.LinuxContext) waitRequest {
	var r waitRequest
	_, _ = binary.Decode(pkt[:64], binary.LittleEndian, &r)
	return r
}
func (p *personaProgram) waitRPC(ctx context.Context, r waitRequest) (waitReply, error) {
	if p.trial.local {
		return p.decide(r)
	}
	var pkt platform.LinuxContext
	if _, err := binary.Encode(pkt[:], binary.LittleEndian, r); err != nil {
		return waitReply{}, err
	}
	if err := p.invoke(ctx, &pkt); err != nil {
		return waitReply{}, err
	}
	var reply waitReply
	_, err := binary.Decode(pkt[:], binary.LittleEndian, &reply)
	return reply, err
}
func (p *personaProgram) submitWait(ctx context.Context, pkt *platform.LinuxContext) error {
	r := waitRequestOf(pkt)
	i, e := waitIndex(r.Address)
	if e != nil {
		return e
	}
	start := time.Now()
	reply, e := p.waitRPC(ctx, r)
	if e != nil {
		return e
	}
	again, e := p.waitRPC(ctx, r)
	if e != nil || reply != again {
		return control.ErrDenied
	}
	if r.Method == 0 && reply.Value == 0 {
		p.trial.pending[i] = r
		p.trial.deadline[i] = start.Add(time.Duration(r.Budget))
	}
	logf("GLENDA:WAIT receipt key=%d op=%d replay=match state=%d", i, r.Serial, reply.State)
	binary.LittleEndian.PutUint64(pkt[64:], reply.Value)
	if event, e := platform.LinuxStep(pkt, true); e != nil || event != 0 {
		return fmt.Errorf("wait ack event=%d: %v", event, e)
	}
	return p.deliver(i, m.Outcome(reply.State))
}
func (p *personaProgram) deliver(i int, state m.Outcome) error {
	r := p.trial.pending[i]
	if r.Serial == 0 || state == m.Waiting {
		return nil
	}
	if state != m.Woken && state != m.Expired {
		return control.ErrDenied
	}
	var pkt platform.LinuxContext
	var status uint64
	if state == m.Expired {
		status = ^uint64(109)
	}
	for j, w := range []uint64{waitDeliver, r.Serial, r.TID, status} {
		binary.LittleEndian.PutUint64(pkt[8*j:], w)
	}
	if event, e := platform.LinuxStep(&pkt, true); e != nil || event != 0 {
		return fmt.Errorf("wait delivery event=%d: %v", event, e)
	}
	p.trial.pending[i] = waitRequest{}
	return nil
}
func (p *personaProgram) pollWait(ctx context.Context) error {
	for i, r := range p.trial.pending {
		if r.Serial == 0 || time.Now().Before(p.trial.deadline[i]) {
			continue
		}
		r.Kind = waitQuery
		x, e := p.waitRPC(ctx, r)
		if e != nil {
			return e
		}
		if e = p.deliver(i, m.Outcome(x.State)); e != nil {
			return e
		}
	}
	return nil
}
func (p *personaProgram) sealWait(ctx context.Context) error {
	req := waitRequest{Kind: waitSeal}
	x, e := p.waitRPC(ctx, req)
	if e != nil {
		return e
	}
	again, e := p.waitRPC(ctx, req)
	if e != nil || x != again {
		return control.ErrDenied
	}
	for j, rec := range x.Records {
		i := j + 2
		if rec.Grant != p.grant(p.trial.pending[i]) || rec.Remaining == 0 || rec.Remaining > p.trial.pending[i].Budget {
			return control.ErrDenied
		}
	}
	p.trial.prepared = x
	logf("GLENDA:WAIT prepared count=2 seal-replay=match")
	return nil
}
func (p *personaProgram) acceptWait() error {
	t := p.trial
	o := &t.owner
	o.mu.Lock()
	defer o.mu.Unlock()
	o.init(2)
	for j, rec := range t.prepared.Records {
		i := j + 2
		g := p.grant(t.pending[i])
		for range 2 {
			if e := o.cuts[j].ImportSingle(o.queues, g, rec.Grant); e != nil {
				return e
			}
		}
		// The original monotonic start remained at B. No peer clock
		// conversion or timeout restart on retries or in transit.
		o.arm(i, g, t.deadline[i])
		logf("GLENDA:WAIT active key=%d op=%d owner=2 version=2 remaining=%d", i, g.Registration.Generation, time.Until(t.deadline[i]))
	}
	t.local = true
	return nil
}
