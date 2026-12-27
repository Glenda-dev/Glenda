//go:build glenda

package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"os"
	"runtime"
	"sync"
	"time"

	"github.com/diskfs/go-diskfs/filesystem/ext4"
	"glenda/runtime/gonative/platform"
	"glenda/services/management/control"
	"glenda/services/management/system/node"
	"glenda/services/network/network/stream"
	"glenda/services/network/portal"
	"glenda/services/storage/remote"
)

// The only Linux instance is on B. Its process, local FDs and loopback TCP
// stay alive. C owns the external sockets. A must surrender the actual mount.
type keeperProgram struct {
	id       uint64
	volume   *remote.Exercise
	cpu      *personaProgram
	returned bool
	streams  *stream.Exercise
	first    chan struct{}
	mu       sync.Mutex
	gate     uint64
	source   control.Peer
	inode    uint32
	uuid     [16]byte
}

func configureKeeper(cfg *node.Config, spec deployment, x *remote.Exercise, s *stream.Exercise) (*keeperProgram, error) {
	if spec.Transfer != 1 || spec.Web != 0 && (spec.Web != 1 || spec.Workload != "linux-keeper-worker" || runtime.GOARCH != "amd64") || !spec.Fresh {
		return nil, control.ErrDenied
	}
	s.ProviderOnly()
	k := &keeperProgram{id: spec.Self, volume: x, streams: s, first: make(chan struct{})}
	if spec.Self == 2 {
		handle := cfg.Business.Command
		cfg.Business.Command = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
			b, status := handle(ctx, p, l, f)
			// The normal volume authority first validates and records Prepare.
			// Withhold only its reply until the reader has closed generation 40.
			if status == 0 && p.Node == 1 && f.Kind == portal.Control && f.Method == 20 {
				select {
				case <-k.first:
				case <-ctx.Done():
					return nil, -5
				}
			}
			return b, status
		}
	}
	if spec.Workload == "linux-keeper-worker" && spec.Self != 3 {
		worker, err := configurePersona(cfg, spec)
		if err != nil {
			return nil, err
		}
		k.cpu = worker
	}
	return k, x.Register("linux-keeper", k)
}

func (k *keeperProgram) CloseGate(s control.Peer, g uint64) error {
	k.mu.Lock()
	defer k.mu.Unlock()
	if s.Node != 1 || s.Boot == 0 || g == 0 || k.gate != 0 && (k.gate != g || k.source != s) {
		return control.ErrDenied
	}
	if k.cpu != nil && !k.returned {
		return control.ErrAgain
	}
	if k.id == 2 {
		select {
		case <-k.first:
		default:
			return control.ErrAgain
		}
	}
	k.gate, k.source = g, s
	return nil
}
func (k *keeperProgram) Inventory(s control.Peer, g uint64) (uint64, []control.Blocker, error) {
	k.mu.Lock()
	defer k.mu.Unlock()
	if k.gate == 0 || k.gate != g || k.source != s {
		return 0, nil, control.ErrDenied
	}
	return 1, nil, nil
}

func (k *keeperProgram) run(ctx context.Context, n *node.Node) error {
	if err := n.WaitFresh(ctx); err != nil {
		return err
	}
	if k.cpu != nil {
		// The worker releases its mappings and CPU before A starts Prepare.
		k.cpu.attach(n)
		if err := k.cpu.run(ctx, k.id); err != nil {
			return fmt.Errorf("worker: %w", err)
		}
		if k.id == 1 {
			k.mu.Lock()
			k.returned = true
			k.mu.Unlock()
		}
	}
	if k.id == 3 {
		logf("GLENDA:KEEP C stream listener=8080")
		return k.volume.Run(ctx)
	}
	if k.id == 1 {
		if err := k.volume.Run(ctx); err != nil {
			return err
		}
		for {
			err := k.volume.Review(ctx)
			if !errors.Is(err, control.ErrAgain) {
				return err
			}
			select {
			case <-ctx.Done():
				return ctx.Err()
			case <-time.After(100 * time.Millisecond):
			}
		}
	}
	return k.target(ctx)
}

// Read or flush exactly one approved page. Revalidate the volume and the
// still-linked inode across changes of mount authority.
func (k *keeperProgram) page(ctx context.Context, write []byte) (data []byte, err error) {
	c, err := k.volume.OpenBlocks(ctx, write == nil)
	if err != nil {
		return nil, err
	}
	defer func() {
		if e := c.Close(); err == nil {
			err = e
		}
	}()
	var uuid [16]byte
	if _, err = c.ReadAt(uuid[:], 1024+104); err != nil {
		return nil, err
	}
	fs, err := c.Mount()
	if err != nil {
		return nil, err
	}
	defer fs.Close()
	stat, err := fs.Stat("/handoff")
	if err != nil {
		return nil, err
	}
	meta, ok := stat.Sys().(*ext4.StatT)
	if !ok || !stat.Mode().IsRegular() || stat.Size() != 4096 || meta.Ino == 0 || meta.Nlink == 0 || k.inode != 0 && (k.inode != meta.Ino || k.uuid != uuid) {
		return nil, control.ErrInvalid
	}
	k.inode, k.uuid = meta.Ino, uuid
	mode := os.O_RDONLY
	if write != nil {
		mode = os.O_RDWR
	}
	f, err := fs.OpenFile("/handoff", mode)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	data = make([]byte, 4096)
	if _, err = io.ReadFull(f, data); err != nil {
		return nil, err
	}
	if write != nil {
		if len(write) != 4096 || !bytes.Equal(data[:16], write[:16]) || !bytes.Equal(data[24:], write[24:]) || string(write[16:24]) != "Linux-B!" {
			return nil, control.ErrInvalid
		}
		if _, err = f.Seek(16, io.SeekStart); err != nil {
			return nil, err
		}
		n, err := f.Write(write[16:24])
		if err != nil {
			return nil, err
		}
		if n != 8 {
			return nil, io.ErrShortWrite
		}
		if err = c.Sync(); err != nil {
			return nil, err
		}
	}
	return data, nil
}

func relay(op, n, gen uint64, b []byte) (int64, error) {
	var p platform.LinuxContext
	le := binary.LittleEndian
	le.PutUint64(p[:], op)
	le.PutUint64(p[8:], n)
	le.PutUint64(p[16:], gen)
	if op == 10 || op == 5 {
		copy(p[32:], b)
	}
	event, err := platform.LinuxStep(&p, true)
	if err != nil || event != 4 {
		return 0, fmt.Errorf("Linux relay %d event=%d err=%v", op, event, err)
	}
	size := int64(le.Uint64(p[:]))
	if (op == 11 || op == 6) && size > 0 {
		if size > int64(len(b)) {
			return 0, control.ErrInvalid
		}
		copy(b, p[32:32+size])
	}
	return size, nil
}
func cachePage(op, gen uint64, data []byte) error {
	for i := 0; i < 4; i++ {
		n, e := relay(op, uint64(i), gen, data[i*1024:i*1024+1024])
		if e != nil {
			return e
		}
		if n != 1024 {
			return io.ErrShortWrite
		}
	}
	return nil
}

// The x86_64 aio thread's first write notifies the worker via eventfd.
// Manifest chunks (sequence zero) do not transfer CPU ownership.
func (p *personaProgram) keeperReturn(packet *platform.LinuxContext) bool {
	return binary.LittleEndian.Uint64(packet[:]) != 0 && (!p.web || binary.LittleEndian.Uint64(packet[64:]) == 1)
}

// While A owns the aio continuation B can run a different Linux slot.
// Its first syscall is held at the trap until the worker returns.
func (k *keeperProgram) dispatch(ctx context.Context, pkt *platform.LinuxContext) error {
	if !k.cpu.web {
		return k.cpu.invoke(ctx, pkt)
	}
	go func() { k.cpu.done <- k.cpu.invoke(ctx, pkt) }()
	var local platform.LinuxContext
	for {
		runtime.Gosched()
		select {
		case err := <-k.cpu.done:
			return err
		case <-ctx.Done():
			return ctx.Err()
		default:
		}
		event, err := platform.LinuxStep(&local, false)
		if err != nil || event != 0 {
			return fmt.Errorf("parallel Linux step event=%d: %v", event, err)
		}
	}
}

func (k *keeperProgram) advance(ctx context.Context) (uintptr, error) {
	if err := ctx.Err(); err != nil {
		return 0, err
	}
	runtime.Gosched()
	var p platform.LinuxContext
	event, err := platform.LinuxStep(&p, false)
	if err == nil && event == 3 && k.cpu != nil && k.cpu.web && !k.returned {
		return 0, k.cpu.invoke(ctx, &p)
	}
	if err != nil || event != 1 || k.cpu == nil {
		return event, err
	}
	if k.returned || !k.cpu.web && binary.LittleEndian.Uint64(p[:]) != 1 {
		return 0, control.ErrDenied
	}
	if err = k.dispatch(ctx, &p); err != nil {
		return 0, err
	}
	if !k.cpu.keeperReturn(&p) {
		return platform.LinuxStep(&p, true)
	}
	// Revoke A before re-entering the original TID on B.
	if err = k.cpu.invoke(ctx, nil); err != nil {
		return 0, err
	}
	k.cpu.mu.Lock()
	k.cpu.closed = true
	k.cpu.link = nil
	k.cpu.mu.Unlock()
	k.mu.Lock()
	k.returned = true
	k.mu.Unlock()
	return platform.LinuxStep(&p, true)
}

func (k *keeperProgram) connectLinux(ctx context.Context) error {
	for {
		event, e := k.advance(ctx)
		if e != nil {
			return e
		}
		if event == 5 {
			_, e = relay(1, 0, 0, nil)
			return e
		}
		if event != 0 {
			return fmt.Errorf("Linux accept event=%d", event)
		}
	}
}

func (k *keeperProgram) exchange(ctx context.Context, c *stream.Client, id uint64) ([]byte, error) {
	b := make([]byte, 8)
	n, e := c.Receive(ctx, id, stream.WaitAll, b)
	if e != nil {
		return nil, e
	}
	if n != 8 {
		return nil, io.ErrUnexpectedEOF
	}
	for _, op := range []uint64{5, 6} {
		i := 0
		for i < len(b) {
			event, e := k.advance(ctx)
			if e != nil {
				return nil, e
			}
			if event != 0 {
				return nil, fmt.Errorf("early event=%d during relay op=%d", event, op)
			}
			got, e := relay(op, uint64(len(b)-i), 0, b[i:])
			if e != nil {
				return nil, e
			}
			if got == -11 || got == -107 {
				continue
			}
			if got <= 0 || got > int64(len(b)-i) {
				return nil, fmt.Errorf("Linux relay op=%d result=%d", op, got)
			}
			i += int(got)
		}
	}
	return b, nil
}

func sendAnswer(ctx context.Context, c *stream.Client, id uint64, b []byte) error {
	for len(b) > 0 {
		n, e := c.Send(ctx, id, b)
		if e != nil {
			return e
		}
		if n == 0 {
			return io.ErrShortWrite
		}
		b = b[n:]
	}
	return nil
}

func (k *keeperProgram) target(ctx context.Context) error {
	c, e := k.streams.Bind(ctx)
	if e != nil {
		return fmt.Errorf("stream: %w", e)
	}
	defer c.Unbind(ctx)
	if k.cpu == nil {
		if e = platform.LinuxStart(); e != nil {
			return e
		}
	}
	initial, e := k.page(ctx, nil)
	if e != nil {
		return fmt.Errorf("initial volume: %w", e)
	}
	if e = cachePage(10, 40, initial); e != nil {
		return e
	}
	if e = k.connectLinux(ctx); e != nil {
		return e
	}
	id, e := c.Accept(ctx, 0)
	if e != nil {
		return e
	}
	first, e := k.exchange(ctx, c, id)
	if e != nil {
		return e
	}
	if !bytes.Equal(first, initial[:8]) {
		return control.ErrInvalid
	}
	if e = sendAnswer(ctx, c, id, first); e != nil {
		return e
	}
	logf("GLENDA:KEEP B open tcp=%d inode=%d offset=8 volume=40", id, k.inode)
	close(k.first)
	if e = k.volume.Run(ctx); e != nil {
		return fmt.Errorf("handoff: %w", e)
	}
	active, e := k.page(ctx, nil)
	if e != nil {
		return e
	}
	if string(active[:16]) != "Glenda-AGlenda-B" {
		return control.ErrInvalid
	}
	if e = cachePage(10, 42, active); e != nil {
		return e
	}
	second, e := k.exchange(ctx, c, id)
	if e != nil {
		return e
	}
	if !bytes.Equal(second, active[8:16]) {
		return control.ErrInvalid
	}
	if e = cachePage(11, 42, active); e != nil {
		return e
	}
	if _, e = k.page(ctx, active); e != nil {
		return fmt.Errorf("flush: %w", e)
	}
	check, e := k.page(ctx, nil)
	if e != nil {
		return e
	}
	if !bytes.Equal(active, check) {
		return control.ErrInvalid
	}
	if e = sendAnswer(ctx, c, id, second); e != nil {
		return e
	}
	logf("GLENDA:KEEP B flushed tcp=%d inode=%d offset=24 volume=42", id, k.inode)
	if _, e = relay(2, 0, 0, nil); e != nil {
		return e
	}
	if e = c.Close(ctx, id); e != nil {
		return e
	}
	if e = k.connectLinux(ctx); e != nil {
		return e
	}
	fresh, e := c.Accept(ctx, 0)
	if e != nil {
		return e
	}
	final, e := k.exchange(ctx, c, fresh)
	if e != nil {
		return e
	}
	if fresh == id || !bytes.Equal(final, check[16:24]) {
		return control.ErrInvalid
	}
	if e = sendAnswer(ctx, c, fresh, final); e != nil {
		return e
	}
	if e = c.Close(ctx, fresh); e != nil {
		return e
	}
	if _, e = relay(2, 0, 0, nil); e != nil {
		return e
	}
	for {
		event, e := k.advance(ctx)
		if e != nil {
			return e
		}
		if event == 2 {
			break
		}
		if event != 0 {
			return control.ErrInvalid
		}
	}
	if e = platform.LinuxStop(); e != nil {
		return e
	}
	logf("GLENDA:KEEP B new tcp=%d inode=%d readback=ok", fresh, k.inode)
	return nil
}
