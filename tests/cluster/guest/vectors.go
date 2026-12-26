//go:build glenda

package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"time"

	"glenda/services/management/system/cluster"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
)

// These staged control records have no authority outside the authenticated
// association and carry only deterministic fixture bytes. Every node verifies
// both directions independently before starting the application's workload.
const vectorNamespace uint64 = 0x5300_0000_0000_0000

func vector(boot, from, to uint64, mode uint16) (portal.Frame, portal.Transfer) {
	op := portal.Op{Epoch: boot, Serial: vectorNamespace | from<<16 | to<<8 | uint64(mode)}
	return portal.Frame{Internal: true, Op: op, Remaining: portal.Unlimited},
		portal.Transfer{Purpose: 4, Mode: mode, Bytes: 65536, Context: portal.ID{Issuer: op.Epoch, Serial: op.Serial}}
}
func vectors(base portal.Config, id uint64, profile uint8) portal.Config {
	cfg := base
	isVector := func(f portal.Frame) bool {
		return f.Kind == portal.Bulk && f.Internal && f.SID == 0 && f.Op.Serial>>56 == vectorNamespace>>56
	}
	cfg.Classify = func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
		if isVector(f) && l == portal.BusinessLane {
			if f.Method == portal.Status || f.Method == portal.Release {
				return portal.Progress
			}
			return portal.New
		}
		if base.Classify != nil {
			return base.Classify(p, l, f)
		}
		return portal.Deny
	}
	cfg.Authorize = func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if isVector(f) {
			parent, req := vector(p.Boot, p.Node, id, t.Mode)
			return p.Node >= 1 && p.Node <= 3 && p.Node != id && p.Boot != 0 && f.Op == parent.Op && req == t && (t.Mode == 1 || profile == 1 && (t.Mode == 2 || t.Mode == 3))
		}
		return base.Authorize != nil && base.Authorize(p, f, t)
	}
	return cfg
}

func checkVectors(ctx context.Context, n *node.Node, profile uint8) error {
	st := n.Status()
	// Followers need not exchange Raft traffic with one another. Issue an
	// authenticated read-only MEMBER request on every ordinary control QP
	// and compare the applied membership independent of leadership.
	view := n.View()
	for id := uint64(1); id <= 3; id++ {
		if id == st.Self {
			continue
		}
		a := n.Association(id)
		if a == nil {
			return portal.ErrClosed
		}
		reply, err := a.Command(ctx, portal.Frame{Kind: portal.MemberMessage, Method: 4, Body: binary.LittleEndian.AppendUint64(nil, view.Version), Remaining: portal.Unlimited})
		if err != nil {
			return err
		}
		peer, err := cluster.ParseView(reply.Body)
		if err != nil || reply.Status != 0 || view.Cluster != peer.Cluster || view.Config != peer.Config || peer.Version != view.Version {
			return fmt.Errorf("control view from node %d: %d %v", id, reply.Status, err)
		}
		for _, record := range view.Members {
			if other, ok := peer.Lookup(record.Node); !ok || record != other {
				return fmt.Errorf("member %d does not match", record.Node)
			}
		}
	}
	modes := uint16(1 + 2*profile)
	for from := uint64(1); from <= 3; from++ {
		for to := uint64(1); to <= 3; to++ {
			if from == to || from != st.Self && to != st.Self {
				continue
			}
			other := from + to - st.Self
			a := n.Association(other)
			if a == nil {
				return portal.ErrClosed
			}
			boot := st.Boot
			if st.Self != from {
				boot = a.Peer().Boot
			}
			for mode := uint16(1); mode <= modes; mode++ {
				parent, req := vector(boot, from, to, mode)
				input := make([]byte, req.Bytes)
				for i := range input {
					input[i] = byte((i*173 + i/257 + int(from)*37 + int(to)*19 + int(mode)) % 251)
				}
				start := time.Now()
				var err error
				if from == st.Self {
					err = sendVector(ctx, a, parent, req, input)
				} else {
					err = verifyVector(ctx, a, parent, req, input)
				}
				if err != nil {
					return fmt.Errorf("vector %d -> %d mode %d: %w", from, to, mode, err)
				}
				logf("GLENDA:VECTOR from=%d to=%d mode=%d bytes=%d elapsed_ns=%d", from, to, mode, len(input), time.Since(start).Nanoseconds())
			}
		}
	}
	logf("GLENDA:VECTORS verified node=%d profile=%d count=%d", st.Self, profile, 4*modes)
	return nil
}
func sendVector(ctx context.Context, a *portal.Association, parent portal.Frame, req portal.Transfer, b []byte) error {
	send := a.Copy
	if req.Mode != 1 {
		send = a.Direct
	}
	token, err := send(ctx, parent, req, b)
	if err != nil {
		return err
	}
	for {
		phase, n, err := a.Status(ctx, parent, portal.BusinessLane, token)
		if err != nil {
			return err
		}
		if n != req.Bytes || phase < 2 || phase > 4 {
			return portal.ErrProtocol
		}
		if phase == 4 {
			return a.Release(ctx, parent, portal.BusinessLane, token)
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(10 * time.Millisecond):
		}
	}
}
func verifyVector(ctx context.Context, a *portal.Association, parent portal.Frame, req portal.Transfer, b []byte) error {
	for {
		token, received, err := a.TakeSealed(parent, req)
		if err == nil {
			if !bytes.Equal(b, received) {
				return portal.ErrProtocol
			}
			if err = a.Finish(token); err != nil {
				return err
			}
			if _, err = a.Take(token, parent, req); !errors.Is(err, portal.ErrDenied) {
				return errors.New("token reused")
			}
			return nil
		}
		if !errors.Is(err, portal.ErrDenied) {
			return err
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(5 * time.Millisecond):
		}
	}
}
