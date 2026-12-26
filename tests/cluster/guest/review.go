//go:build glenda

package main

import (
	"context"
	"errors"
	"fmt"
	"sync"

	c "glenda/services/management/control"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
	"glenda/services/storage/remote"
)

// A second, independently journaled service on B has one prepared import.
// It never receives permission to publish it. Only the real 42 page containing
// that item triggers the activation attempt and the subsequent cancellation.
type importCensus struct {
	mu             sync.Mutex
	gate           *c.Gate
	source         c.Peer
	pending        c.Blocker
	seal           c.Request
	blocked, empty uint64
	dropped        bool
}

func (s *importCensus) prepare(n *node.Node, disk remote.Volume) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	v := n.View()
	a, ok := v.Lookup(1)
	b, own := v.Lookup(2)
	if !ok || !own || a.Boot == 0 || b.Boot != n.Status().Boot {
		return c.ErrDenied
	}
	d, err := remote.CutStore(disk, 25)
	if err != nil {
		return err
	}
	s.source = c.Peer{Node: 1, Boot: a.Boot}
	root := cutRef(712)
	l := c.Local{Self: c.Peer{Node: 2, Boot: b.Boot}, Cluster: v.Cluster, Disk: d, Fresh: true,
		Admit: func(c.Peer, c.Request) bool { return false },
		Authorize: func(p c.Peer, q c.Request) bool {
			return p == s.source && q.Expected == a.Boot && (q.Method == 40 || q.Method == 42)
		}}
	s.gate, err = c.OpenGate(l, root, s.source, nil)
	if err != nil {
		return err
	}
	s.seal = c.Request{Object: root, Method: 40, Op: c.Op{Epoch: a.Boot, Serial: cutSpace + 713}, Expected: a.Boot, Source: s.source, Gate: a.Boot}
	s.pending = c.Blocker{Object: cutRef(714), Owner: s.source, Family: c.Branch, Reason: c.Participants, Generation: 7}
	if err = s.gate.Track(s.pending); err != nil || !s.gate.CanActivate(s.pending) {
		return fmt.Errorf("failed to register pending import: %v", err)
	}
	logf("GLENDA:GATE B prepared source=%d object=714 generation=7 published=false", a.Boot)
	return nil
}

func (s *importCensus) CloseGate(a c.Peer, g uint64) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.gate == nil || a != s.source || g != s.seal.Gate {
		return c.ErrDenied
	}
	_, err := s.gate.Handle(a, s.seal)
	return err
}

func (s *importCensus) Inventory(a c.Peer, g uint64) (uint64, []c.Blocker, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.gate == nil || a != s.source || g != s.seal.Gate {
		return 0, nil, c.ErrDenied
	}
	q := c.Request{Object: s.seal.Object, Method: 42, Op: s.seal.Op, Expected: a.Boot, Limit: 1}
	data, err := s.gate.Handle(a, q)
	if err != nil {
		return 0, nil, err
	}
	page, err := c.ParsePage(data)
	if err != nil || page.Next != c.End {
		return 0, nil, c.ErrInvalid
	}
	return page.Version, page.Blockers, nil
}

// Process the real request before injecting the lost confirmation. Observing
// the first pass, or an empty report from another node, cannot replace it.
func (s *importCensus) wrap(cfg *node.Config) {
	command := cfg.Business.Command
	cfg.Business.Command = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		b, status := command(ctx, p, l, f)
		if status != 0 || f.Kind != portal.Control || f.Method != 42 {
			return b, status
		}
		s.mu.Lock()
		defer s.mu.Unlock()
		q, err := c.ParseRequest(f.Method, c.Op(f.Op), f.Body)
		page, e := c.ParsePage(b)
		if err != nil || e != nil || c.Peer(p) != s.source || q.Expected != p.Boot || page.Next != c.End {
			return nil, -7
		}
		switch {
		case s.blocked == 0:
			late := s.pending
			late.Object = cutRef(715)
			if len(page.Blockers) != 1 || page.Blockers[0] != s.pending || s.gate.CanActivate(s.pending) || s.gate.Track(late) != c.ErrDenied || s.gate.CanActivate(late) {
				return nil, -5
			}
			if err := s.gate.Release(s.pending, func(b c.Blocker) bool { return b == s.pending && !s.gate.CanActivate(b) }); err != nil {
				return nil, -5
			}
			s.blocked = page.Version
			logf("GLENDA:GATE B page source=%d version=%d pending=1 activation=denied late=denied original=cancelled", p.Boot, page.Version)
		case len(page.Blockers) != 0 || page.Version <= s.blocked || s.empty != 0 && page.Version != s.empty:
			return nil, -5
		case q.Limit == 1:
			if s.empty == 0 {
				return nil, -5
			}
			if !s.dropped {
				s.dropped = true
				logf("GLENDA:GATE B confirmation source=%d version=%d pending=0 result=withheld", p.Boot, page.Version)
				return nil, -20
			}
			logf("GLENDA:GATE B confirmation source=%d version=%d pending=0 result=delivered", p.Boot, page.Version)
		default:
			s.empty = page.Version
			logf("GLENDA:GATE B page source=%d version=%d pending=0", p.Boot, page.Version)
		}
		return b, status
	}
}

func reviewCuts(ctx context.Context, id uint64, x *remote.Exercise) error {
	if err := x.Run(ctx); err != nil || id != 1 {
		return err
	}
	for i, want := range []error{c.ErrAgain, portal.RemoteError(-20)} {
		if err := x.Review(ctx); !errors.Is(err, want) || x.WithdrawalRecorded() {
			return fmt.Errorf("unsafe review step %d: %v", i, err)
		}
		logf("GLENDA:GATE A retry=%d reason=%s shutdown=denied", i+1, []string{"pending", "missing-confirmation"}[i])
	}
	if err := x.Review(ctx); err != nil {
		return err
	}
	if !x.WithdrawalRecorded() {
		return c.ErrDenied
	}
	return nil
}
