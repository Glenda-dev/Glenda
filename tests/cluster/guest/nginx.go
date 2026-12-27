//go:build glenda

package main

import (
	"context"
	"errors"
	"fmt"
	"glenda/services/management/control"
	"io/fs"
	"runtime"
	"time"

	"glenda/runtime/gonative/platform"
	"glenda/services/management/nginx"
	"glenda/services/management/system/node"
	"glenda/services/network/network/stream"
	"glenda/services/storage/remote"
)

type nginxProgram struct {
	service  *nginx.Service
	movement *nginx.Movement
	volume   *remote.Exercise
	sockets  *stream.Exercise
	node     *node.Node
	evacuate bool
	libc     bool
	blocks   *remote.Client
}

func configureNginx(_ context.Context, cfg *node.Config, spec deployment, volume *remote.Exercise, sockets *stream.Exercise) (*nginxProgram, error) {
	p := &nginxProgram{volume: volume, sockets: sockets, evacuate: spec.Web == 12, libc: spec.WebLibc}
	sockets.ProviderOnly()
	volume.EnableReadView()
	if spec.Self == 3 {
		return p, nil
	}
	machine := map[string]uint64{"amd64": 62, "arm64": 183, "riscv64": 243, "loong64": 258}[runtime.GOARCH]
	s, e := nginx.New(nginx.Config{Monotonic: runtime.GlendaMonotonic, Local: spec.Self, Machine: machine, Master: 2, Worker: 3, ReplayMaps: spec.WebLibc, Log: logf, Admit: func() bool { return p.node != nil && p.node.Status().Valid }, LoadWord: platform.Word, WaitResult: platform.WaitResult, Peer: func(id uint64) uint64 {
		if p.node == nil {
			return 0
		}
		peer, ok := p.node.View().Lookup(id)
		if !ok {
			return 0
		}
		return peer.Boot
	}})
	if e != nil {
		return nil, e
	}
	p.service = s
	cfg.Business = s.Configure(cfg.Business)
	if spec.Web != 0 {
		p.movement, e = s.Movement(spec.App, spec.Web, func(manager uint64, plan []byte) (nginx.WebPlatform, nginx.Image, error) {
			local, e := platform.WebMovement(manager, plan)
			if e != nil {
				return nil, nginx.Image{}, e
			}
			return local, nginx.Image{Plan: local.Plan, Backing: local.Backing, Point: local.Point, Profile: local.Profile, Build: local.Build}, nil
		})
		if e != nil {
			return nil, e
		}
		if spec.WebShared {
			if e = p.movement.EnableSharedWords(); e != nil {
				return nil, e
			}
		}
		if spec.WebFaults {
			if e = p.movement.InterruptReceipts(); e != nil {
				return nil, e
			}
		}
		cfg.Business = p.movement.Configure(cfg.Business)
		if p.evacuate {
			if e = volume.Register("web", p.movement); e != nil {
				return nil, e
			}
		}
	}
	return p, nil
}
func (p *nginxProgram) attach(n *node.Node) {
	p.node = n
	if p.service != nil {
		p.service.Attach(n)
	}
}
func (p *nginxProgram) handle(ctx context.Context, m platform.Message) error {
	for p.evacuate && !p.node.Status().Valid {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(5 * time.Millisecond):
		}
	}
	if m.Handle == 6 && m.PID == 3 && (m.Method == 1 || m.Method == 3) && p.movement != nil {
		addr, errno, err := p.movement.Map(ctx, m.Ticket)
		if err != nil {
			return err
		}
		return m.Complete(0, errno, addr, nil)
	}
	r, e := p.service.Handle(ctx, nginx.Request{Ticket: m.Ticket, PID: m.PID, TID: m.TID, Handle: m.Handle, Method: m.Method, Payload: m.Payload}, m)
	if e != nil || r.Forwarded {
		return e
	}
	if r.Business != 0 && r.Business != 11 && r.Business != 2 {
		logf("GLENDA:NGINX request pid=%d tid=%d ticket=%d h=%d op=%d errno=%d", m.PID, m.TID, m.Ticket, m.Handle, m.Method, r.Business)
	}
	return m.Complete(0, r.Business, r.Value, r.Payload)
}
func (p *nginxProgram) run(ctx context.Context, id uint64) error {
	if id == 3 {
		if p.evacuate {
			return p.volume.Run(ctx)
		}
		return nil
	}
	if id == 1 {
		if e := p.service.Ready(ctx); e != nil {
			return fmt.Errorf("nginx binding: %w", e)
		}
	}
	app, e := platform.LaunchWeb()
	if e != nil {
		return fmt.Errorf("web launch: %w", e)
	}
	if id == 2 {
		blocks, e := p.volume.OpenReadView(ctx)
		if e != nil {
			return fmt.Errorf("nginx volume: %w", e)
		}
		p.blocks = blocks
		root, e := blocks.Mount()
		if e != nil {
			return fmt.Errorf("nginx ext4: %w", e)
		}
		tcp, e := p.sockets.Bind(ctx)
		if e != nil {
			return fmt.Errorf("nginx tcp: %w", e)
		}
		if e = p.service.Provide(root, tcp); e != nil {
			return e
		}
		logf("GLENDA:NGINX provider node=2 volume=3 stream=3")
	}
	logf("GLENDA:NGINX platform node=%d epoch=%d", id, app.Epoch)
	failures := make(chan error, 64)
	if p.evacuate {
		p.movement.OnTransfer(func(ctx context.Context, released func() error) (fs.FS, error) {
			if id == 1 {
				return nil, p.volume.Run(ctx)
			}
			stats := p.blocks.CacheStats()
			logf("GLENDA:WEB cache generation=%d hits=%d misses=%d fetched=%d calls=%d evictions=%d", stats.Generation, stats.HitBytes, stats.MissBytes, stats.FetchedBytes, stats.Fetches, stats.Evictions)
			if err := p.blocks.Close(); err != nil {
				return nil, err
			}
			if err := released(); err != nil {
				return nil, err
			}
			go func() {
				if err := p.volume.Run(ctx); err != nil {
					failures <- fmt.Errorf("volume: %w", err)
					return
				}
				if err := p.movement.Release(); err != nil {
					failures <- fmt.Errorf("release: %w", err)
				}
			}()
			if e := p.volume.WaitTransferred(ctx); e != nil {
				return nil, e
			}
			blocks, e := p.volume.OpenReadView(ctx)
			if e != nil {
				return nil, e
			}
			p.blocks = blocks
			return blocks.Mount()
		})
	}
	move := func() {
		if e := p.movement.Run(ctx); e != nil {
			failures <- fmt.Errorf("web movement: %w", e)
			return
		}
		if p.evacuate {
			watch := p.movement.Watch
			if p.libc {
				watch = p.movement.WatchLibc
			}
			if e := watch(ctx); e != nil {
				failures <- fmt.Errorf("web drain: %w", e)
			}
		}
	}
	if id == 2 && p.movement != nil {
		go move()
	}
	for ctx.Err() == nil {
		select {
		case e := <-failures:
			return e
		default:
		}
		event, m, e := app.Poll()
		if e != nil {
			return fmt.Errorf("web poll: %w", e)
		}
		switch event {
		case platform.Idle:
			runtime.Gosched()
		case platform.Request:
			go func() {
				if err := p.handle(ctx, m); err != nil {
					failures <- fmt.Errorf("web pid=%d tid=%d ticket=%d h=%d op=%d: %w", m.PID, m.TID, m.Ticket, m.Handle, m.Method, err)
				}
			}()
		case platform.EventPoolReady:
			if id != 1 || p.movement == nil {
				return fmt.Errorf("unexpected pool migration")
			}
			go move()
		case platform.EventDrained:
			if id != 1 || !p.evacuate {
				return fmt.Errorf("unexpected web drain")
			}
			go func() {
				if err := p.movement.Evacuate(ctx); err != nil {
					failures <- fmt.Errorf("web evacuation: %w", err)
					return
				}
				for {
					err := p.volume.Review(ctx)
					if err == nil {
						logf("GLENDA:WEB ready-to-stop node=1")
						return
					}
					if !errors.Is(err, control.ErrAgain) {
						failures <- fmt.Errorf("web review: %w", err)
						return
					}
					select {
					case <-ctx.Done():
						return
					case <-time.After(100 * time.Millisecond):
					}
				}
			}()
		case platform.Exited:
			logf("GLENDA:NGINX exit node=%d", id)
			return nil
		default:
			return fmt.Errorf("unexpected web event %d", event)
		}
	}
	return ctx.Err()
}
