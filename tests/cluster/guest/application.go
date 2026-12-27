//go:build glenda

package main

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"runtime"
	"time"

	"glenda/runtime/gonative/platform"
	"glenda/services/management/asyncfile"
	"glenda/services/management/control/migration"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
	"glenda/services/storage/remote"
)

const applicationEpoch = 1<<56 | 1

type program struct {
	files   *asyncfile.Endpoint
	move    *migration.Move
	node    *node.Node
	current platform.Message
}

func configureProgram(cfg *node.Config, spec deployment, volume *remote.Exercise, disk platform.Disk) (*program, error) {
	p := new(program)
	if spec.Self == 3 {
		return p, nil
	}
	files, err := asyncfile.New(asyncfile.Config{
		Local: spec.Self, Provider: 2, PID: 2, Epoch: applicationEpoch,
		Open: func(ctx context.Context, name string) (io.ReaderAt, error) {
			if name != "/input" || spec.Self != 2 {
				return nil, portal.ErrDenied
			}
			data, err := volume.ReadInput(ctx)
			if err != nil {
				return nil, fmt.Errorf("remote ext4 read %q: %w", name, err)
			}
			logf("GLENDA:APP ext4 file=%s bytes=%d volume-node=3", name, len(data))
			return bytes.NewReader(data), nil
		},
		Revoke:       func(_ context.Context, port, claim uint64) error { return p.current.Revoke(port, claim) },
		TransferMode: spec.Transfer, FSHandles: spec.FSHandles, Log: logf, Faults: true,
	})
	if err != nil {
		return nil, err
	}
	p.files = files
	cfg.Business = files.Configure(cfg.Business)
	if spec.Workload != "async" {
		local, err := platform.LocalMovement(spec.App)
		if err != nil {
			return nil, fmt.Errorf("movement grant: %w", err)
		}
		admit := func() bool { return p.node != nil && p.node.Status().Valid }
		c := migration.MoveConfig{Local: spec.Self, Platform: local, Profile: local.Profile, Build: local.Build, App: spec.App,
			HandleCut: files.HandleCut, Faults: true, Admit: admit, Log: logf}
		if spec.FSHandles != 0 {
			c.Observe = func(r migration.MoveCounts) {
				logf("GLENDA:MOVE traffic node=%d commands=%d command_bytes=%d record_bytes=%d",
					spec.Self, r.Commands, r.CommandBytes, r.RecordBytes)
				for method, count := range r.Methods {
					if count != 0 {
						logf("GLENDA:MOVE sent node=%d method=%d count=%d", spec.Self, method, count)
					}
				}
			}
		}
		if spec.PrivateMemory {
			c.PrivateMode = spec.Transfer
			if spec.PrivateHolds {
				probe := &admissionProbe{Movement: local, mode: spec.Transfer, source: spec.Self == 1}
				c.Platform = probe
				if spec.Self == 1 {
					cfg.RCDevice = admissionDevice{cfg.RCDevice, probe}
				}
			}
		}
		if spec.Workload != "move" {
			h, err := files.NewHandoff(asyncfile.HandoffConfig{Disk: platform.PortStore(disk), Cluster: spec.Cluster, Admit: admit, Faults: true})
			if err != nil {
				return nil, err
			}
			cfg.Business = h.Configure(cfg.Business)
			c.Dependency = h
		}
		p.move, err = migration.NewMove(c)
		if err != nil {
			return nil, err
		}
		cfg.Business = p.move.Configure(cfg.Business)
		logf("GLENDA:APP local epoch=%d cpu=%d ext=%d digest=%x", local.Epoch, local.Profile[0], local.Profile[2], local.Build[:8])
	}
	return p, nil
}
func (p *program) attach(n *node.Node) {
	p.node = n
	if p.move != nil {
		p.move.Attach(n)
	}
	if p.files != nil {
		p.files.Attach(n)
	}
}

func (p *program) run(ctx context.Context, id uint64) error {
	if id != 1 && p.move == nil {
		return nil
	}
	if err := p.files.ReadyHandles(); err != nil {
		return fmt.Errorf("initial handle table: %w", err)
	}
	app, err := platform.Launch()
	if err != nil {
		return fmt.Errorf("launch application: %w", err)
	}
	if app.Epoch != applicationEpoch {
		return fmt.Errorf("unexpected application epoch %d", app.Epoch)
	}
	active := time.Now()
	var count uint64
	moved := false
	for ctx.Err() == nil {
		event, m, err := app.Poll()
		if err != nil {
			return fmt.Errorf("poll application: %w", err)
		}
		switch event {
		case platform.Idle:
			runtime.Gosched()
		case platform.Request:
			p.current = m
			answer, err := p.files.Handle(ctx, asyncfile.Request{PID: m.PID, TID: m.TID, Serial: m.Ticket, Method: m.Method, Payload: m.Payload}, m)
			if err != nil {
				return fmt.Errorf("application request %d: %w", m.Ticket, err)
			}
			if err = m.Complete(answer.Status, answer.Business, answer.Value, answer.Payload); err != nil {
				return fmt.Errorf("reply %d status=%d: %w", m.Ticket, answer.Status, err)
			}
			count++
		case platform.Checkpoint, platform.Prepared:
			if moved || p.move == nil || (event == platform.Checkpoint) != (id == 1) {
				return fmt.Errorf("unregistered move state %d", event)
			}
			if err = p.move.Run(ctx); err != nil {
				return fmt.Errorf("move node %d: %w", id, err)
			}
			moved = true
		case platform.Retired:
			if id != 1 || !moved {
				return fmt.Errorf("unexpected application retirement")
			}
			logf("GLENDA:APP retired pid=2 exit=false requests=%d", count)
			return nil
		case platform.Exited:
			if p.move != nil && (!moved || id != 2) {
				return fmt.Errorf("premature exit at node %d status %d", id, m.Ticket)
			}
			if m.Ticket != 0 {
				return fmt.Errorf("native client exited %d after %d requests", m.Ticket, count)
			}
			logf("GLENDA:APP verified status=0 requests=%d elapsed_ns=%d", count, time.Since(active).Nanoseconds())
			return nil
		default:
			return fmt.Errorf("unexpected application state %d", event)
		}
	}
	return ctx.Err()
}
