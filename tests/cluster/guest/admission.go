//go:build glenda

package main

import (
	"context"
	"fmt"
	"sync/atomic"
	"syscall"

	"glenda/runtime/gonative/platform"
	"glenda/services/network/portal"
)

// Only the signed admission trial installs this observer. The RC device
// still owns the QPs, registrations, memory keys, work requests and CQEs.
type admissionProbe struct {
	*platform.Movement
	mode    uint16
	source  bool
	held    atomic.Bool
	checked bool
}

type admissionDevice struct {
	portal.RCDevice
	probe *admissionProbe
}

func (d admissionDevice) Connect(ctx context.Context, peer portal.Peer, lane uint8, client bool, link [32]byte, slots int) (portal.QueuePair, error) {
	q, err := d.RCDevice.Connect(ctx, peer, lane, client, link, slots)
	if err != nil || peer.Node != 2 || lane != portal.BusinessLane {
		return q, err
	}
	staging, ok := q.(portal.Staging)
	if !ok {
		q.Close()
		return nil, portal.ErrDenied
	}
	return &admissionQueue{q, staging, d.probe}, nil
}

type admissionQueue struct {
	portal.QueuePair
	portal.Staging
	probe *admissionProbe
}

// The /input completion is a 20 KiB prefix of the 64 KiB loan. Neither
// the 64 KiB connection vectors nor the 6 byte filename can trigger it.
func (q *admissionQueue) pending(mode uint16, w portal.Window) error {
	if mode != q.probe.mode || w.Bytes != 20480 {
		return nil
	}
	if !w.Valid() || !q.probe.held.CompareAndSwap(false, true) {
		return fmt.Errorf("repeated or invalid output registration")
	}
	if _, err := q.probe.Movement.Regions(2); err != syscall.EBUSY {
		return fmt.Errorf("live registration admitted or wrong refusal: %v", err)
	}
	logf("GLENDA:ADMISSION registered mode=%d bytes=%d result=busy", mode, w.Bytes)
	return nil
}

func (q *admissionQueue) ExposeWrite(n int) (portal.Registration, error) {
	r, err := q.Staging.ExposeWrite(n)
	if err == nil {
		if e := q.pending(2, r.Window()); e != nil {
			r.Revoke()
			return nil, e
		}
	}
	return r, err
}

func (q *admissionQueue) Read(w portal.Window, b []byte) error {
	if err := q.pending(3, w); err != nil {
		return err
	}
	return q.Staging.Read(w, b)
}

func (p *admissionProbe) Regions(pid uint64) ([][4]uint64, error) {
	if p.source {
		if !p.held.Load() {
			return nil, fmt.Errorf("missing live RC registration")
		}
		for _, kind := range []uint64{1, 2} {
			if err := p.AdmissionHold(kind); err != nil {
				return nil, fmt.Errorf("admission hold %d: %w", kind, err)
			}
			_, denied := p.Movement.Regions(pid)
			if err := p.AdmissionHold(0); err != nil {
				return nil, fmt.Errorf("release admission hold %d: %w", kind, err)
			}
			if denied != syscall.EINVAL {
				return nil, fmt.Errorf("hold %d changed admission: %v", kind, denied)
			}
			logf("GLENDA:ADMISSION hold=%d denied released=1", kind)
		}
	}
	return p.Movement.Regions(pid)
}

func (p *admissionProbe) WritePage(pid, va uint64, page []byte) error {
	if p.checked {
		return p.Movement.WritePage(pid, va, page)
	}
	p.checked = true
	probe := make([]byte, 4096)
	if p.Movement.ReadPage(pid, va, probe) != syscall.EINVAL ||
		p.Movement.WritePage(pid, va+4096, probe) != syscall.EINVAL {
		return fmt.Errorf("accepted wrong page direction or offset")
	}
	if err := p.Movement.WritePage(pid, va, page); err != nil {
		return err
	}
	if p.Movement.WritePage(pid, va, probe) != syscall.EINVAL {
		return fmt.Errorf("reused old page offset")
	}
	logf("GLENDA:ADMISSION target wrong-direction=denied gap=denied replay=denied")
	return nil
}
