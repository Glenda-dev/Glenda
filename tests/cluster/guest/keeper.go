//go:build glenda

package main

import (
	"bytes"
	"context"
	"crypto/sha256"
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
	"glenda/services/fs/vfs"
	"glenda/services/management/control"
	"glenda/services/management/system/node"
	"glenda/services/network/network/stream"
	"glenda/services/network/portal"
	"glenda/services/storage/remote"
)

// The only Linux instance is on B. Its process, local FDs and loopback TCP
// stay alive. C owns the external sockets. A must surrender the actual mount.
type keeperProgram struct {
	wire     *wireHTTP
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
	cold     uint32
	uuid     [16]byte
	renamed  bool
	replaced [8]byte
}

func configureKeeper(cfg *node.Config, spec deployment, x *remote.Exercise, s *stream.Exercise) (*keeperProgram, error) {
	if spec.Transfer != 1 || spec.Web != 0 && (spec.Web > 5 || spec.Workload != "linux-keeper-worker") || !spec.Fresh {
		return nil, control.ErrDenied
	}
	s.ProviderOnly()
	k := &keeperProgram{id: spec.Self, volume: x, streams: s, first: make(chan struct{})}
	if spec.Self == 2 {
		if spec.Web >= 4 {
			k.wire = &wireHTTP{direct: spec.Web == 5}
		}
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
	path := "/handoff"
	if k.renamed {
		path = "/renamed"
	}
	stat, err := fs.Stat(path)
	if err != nil {
		return nil, err
	}
	meta, ok := stat.Sys().(*ext4.StatT)
	if !ok || !stat.Mode().IsRegular() || stat.Size() != 4096 || meta.Ino == 0 || meta.Nlink == 0 || k.inode != 0 && (k.inode != meta.Ino || k.uuid != uuid) {
		return nil, control.ErrInvalid
	}
	k.inode, k.uuid = meta.Ino, uuid
	if k.cpu != nil && k.cpu.trial != nil && k.cold == 0 {
		st, e := fs.Stat("/input")
		if e != nil {
			return nil, e
		}
		m, ok := st.Sys().(*ext4.StatT)
		if !ok || !st.Mode().IsRegular() || st.Size() != 20480 || m.Ino == 0 || m.Nlink == 0 {
			return nil, control.ErrInvalid
		}
		k.cold = m.Ino
		logf("GLENDA:COLD B metadata inode=%d volume=40", k.cold)
	}
	mode := os.O_RDONLY
	if write != nil {
		mode = os.O_RDWR
	}
	f, err := fs.OpenFile(path, mode)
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
	if op == 10 || op == 12 || op == 5 || op == 67 {
		copy(p[32:], b)
	}
	event, err := platform.LinuxStep(&p, true)
	if err != nil || event != 4 {
		return 0, fmt.Errorf("Linux relay %d event=%d err=%v", op, event, err)
	}
	size := int64(le.Uint64(p[:]))
	if (op == 11 || op == 6 || op == 68) && size > 0 {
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

// The Linux aio thread's first write notifies the worker via eventfd.
// Manifest chunks (sequence zero) do not transfer CPU ownership.
func (p *personaProgram) keeperReturn(packet *platform.LinuxContext) bool {
	write := uint64(64)
	if runtime.GOARCH == "amd64" {
		write = 1
	}
	return !p.blocked && binary.LittleEndian.Uint64(packet[:]) != 0 && (!p.web || linuxNumber(packet) == write)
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
	if k.cpu != nil && k.cpu.trial != nil {
		if e := k.cpu.pollWait(ctx); e != nil {
			return 0, e
		}
	}
	event, err := platform.LinuxStep(&p, false)
	if err == nil && event == 3 && k.cpu != nil && k.cpu.trial != nil && binary.LittleEndian.Uint64(p[:]) == ^uint64(5) {
		if !k.returned || !k.renamed || k.cpu.link != nil || k.cpu.n.Association(1) != nil || k.cold == 0 {
			return 0, control.ErrDenied
		}
		return 0, k.fetchCold(ctx)
	}
	if err == nil && event == 3 && k.cpu != nil && k.cpu.trial != nil && binary.LittleEndian.Uint64(p[:]) == waitSubmit {
		return 0, k.cpu.submitWait(ctx, &p)
	}
	if err == nil && event == 3 && k.cpu != nil && k.cpu.web && !k.returned {
		parked := k.cpu.blocked && binary.LittleEndian.Uint64(p[:]) == ^uint64(0)
		if parked && k.cpu.trial != nil {
			if err = k.cpu.sealWait(ctx); err != nil {
				return 0, err
			}
		}
		if err = k.cpu.invoke(ctx, &p); err != nil || !parked {
			return 0, err
		}
		return k.retire(ctx, &p)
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
	return k.retire(ctx, &p)
}

func (k *keeperProgram) retire(ctx context.Context, p *platform.LinuxContext) (uintptr, error) {
	// Revoke A before re-entering the original TID on B.
	if err := k.cpu.invoke(ctx, nil); err != nil {
		return 0, err
	}
	if k.cpu.trial != nil {
		if err := k.cpu.acceptWait(); err != nil {
			return 0, err
		}
	}
	k.cpu.mu.Lock()
	k.cpu.closed = true
	k.cpu.link = nil
	k.cpu.mu.Unlock()
	k.mu.Lock()
	k.returned = true
	k.mu.Unlock()
	return platform.LinuxStep(p, true)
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
	if k.wire != nil {
		return k.exchangeHTTP(ctx, c, id)
	}
	b := make([]byte, 8)
	n, e := c.Receive(ctx, id, stream.WaitAll, b)
	if e != nil {
		return nil, e
	}
	if n != 8 {
		return nil, io.ErrUnexpectedEOF
	}
	if k.renamed && string(b) == "after--A" {
		b = append(b, k.replaced[:]...)
	}
	for _, op := range []uint64{5, 6} {
		if op == 6 {
			b = b[:8]
		}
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

// The C block client is opened only after A is disconnected. Keep a
// description open across both namespace operations, and use a distinct
// open for the first read of the new name.
func (k *keeperProgram) replace(ctx context.Context, active []byte, runLinux func() error) (err error) {
	c, err := k.volume.OpenBlocks(ctx, false)
	if err != nil {
		return err
	}
	defer func() {
		if e := c.Close(); err == nil {
			err = e
		}
	}()
	var uuid [16]byte
	if _, err = c.ReadAt(uuid[:], 1128); err != nil {
		return err
	}
	if uuid != k.uuid {
		return control.ErrInvalid
	}
	m, err := vfs.MountWritable(c)
	if err != nil {
		return fmt.Errorf("mount: %w", err)
	}
	const old, newFile, fresh = 70, 71, 72
	if err = m.Open(old, "handoff", false); err != nil {
		return err
	}
	if err = m.Rename("handoff", "renamed"); err != nil {
		return err
	}
	if err = m.Open(newFile, "handoff", true); err != nil {
		return err
	}
	if n, e := m.Write(newFile, []byte("Fresh-C!")); e != nil || n != 8 {
		return fmt.Errorf("replacement write n=%d: %v", n, e)
	}
	if err = m.Close(newFile); err != nil {
		return err
	}
	if err = m.Sync(); err != nil {
		return err
	}
	if err = m.Open(fresh, "handoff", false); err != nil {
		return err
	}
	original, _, err := m.Info(old)
	if err != nil {
		return err
	}
	current, _, err := m.Info(fresh)
	if err != nil {
		return err
	}
	if original.Inode != uint64(k.inode) || current.Inode == original.Inode || current.Unlinked || original.Unlinked {
		return control.ErrInvalid
	}
	var before [16]byte
	if n, e := m.Read(old, before[:]); e != nil || n != 16 || string(before[:]) != "Glenda-AGlenda-B" {
		return control.ErrInvalid
	}
	if n, e := m.Read(fresh, k.replaced[:]); e != nil || n != 8 || string(k.replaced[:]) != "Fresh-C!" {
		return control.ErrInvalid
	}
	if err = m.Close(fresh); err != nil {
		return err
	}
	k.renamed = true
	logf("GLENDA:KEEP B renamed old=%d new=%d old-read=16 new-read=8", original.Inode, current.Inode)
	if err = runLinux(); err != nil {
		return err
	}
	// Write only the validated dirty range, through the original open
	// description. Its cursor was advanced by the read after rename.
	var disk [4096]byte
	if n, e := m.ReadAt(old, disk[:], 0); e != nil || n != len(disk) || !bytes.Equal(disk[:16], active[:16]) || !bytes.Equal(disk[24:], active[24:]) || string(active[16:24]) != "Linux-B!" {
		return control.ErrInvalid
	}
	if n, e := m.Write(old, active[16:24]); e != nil || n != 8 {
		return fmt.Errorf("old OFD write n=%d: %v", n, e)
	}
	if err = m.Sync(); err != nil {
		return err
	}
	if info, pos, e := m.Info(old); e != nil || pos != 24 || info.Inode != original.Inode {
		return control.ErrInvalid
	}
	logf("GLENDA:KEEP B synced old=%d offset=24", original.Inode)
	if err = m.Close(old); err != nil {
		return err
	}
	if err = m.Unmount(); err != nil {
		return err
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
	if k.wire != nil && k.wire.direct {
		if e = proxyCommand(64, 0, 0); e != nil {
			return e
		}
	}
	if e = k.connectLinux(ctx); e != nil {
		return e
	}
	var id uint64
	if k.wire != nil && k.wire.direct {
		if e = k.awaitSocket(ctx, c, 65, 0); e != nil {
			return e
		}
	}
	if k.wire == nil {
		id, e = c.Accept(ctx, 0)
	} else {
		id, e = k.wire.first(ctx, c)
	}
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
	if e = k.answer(ctx, c, id, first); e != nil {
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
	var second []byte
	runLinux := func() error {
		if err := cachePage(10, 42, active); err != nil {
			return err
		}
		var err error
		if second, err = k.exchange(ctx, c, id); err != nil {
			return err
		}
		if !bytes.Equal(second, active[8:16]) {
			return control.ErrInvalid
		}
		return cachePage(11, 42, active)
	}
	if k.cpu != nil && k.cpu.blocked {
		if e = k.replace(ctx, active, runLinux); e != nil {
			return fmt.Errorf("replacement: %w", e)
		}
	} else {
		if e = runLinux(); e != nil {
			return e
		}
		if _, e = k.page(ctx, active); e != nil {
			return fmt.Errorf("flush: %w", e)
		}
	}
	check, e := k.page(ctx, nil)
	if e != nil {
		return e
	}
	if !bytes.Equal(active, check) {
		return control.ErrInvalid
	}
	if e = k.answer(ctx, c, id, second); e != nil {
		return e
	}
	if k.wire != nil {
		if e = k.checkHTTP(ctx); e != nil {
			return e
		}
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
	expected := check[16:24]
	if k.renamed {
		expected = k.replaced[:]
	}
	if fresh == id || !bytes.Equal(final, expected) {
		return control.ErrInvalid
	}
	if e = k.answer(ctx, c, fresh, final); e != nil {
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

// Open a fresh, uncached C binding only when the Linux pread is stopped.
// /input is a separate, still-linked immutable fixture on the same volume.
func (k *keeperProgram) fetchCold(ctx context.Context) (err error) {
	c, err := k.volume.OpenBlocks(ctx, true)
	if err != nil {
		return err
	}
	defer func() {
		if e := c.Close(); err == nil {
			err = e
		}
	}()
	var uuid [16]byte
	if _, err = c.ReadAt(uuid[:], 1128); err != nil {
		return err
	}
	if uuid != k.uuid {
		return control.ErrDenied
	}
	fs, err := c.Mount()
	if err != nil {
		return err
	}
	defer fs.Close()
	f, err := fs.OpenFile("/input", os.O_RDONLY)
	if err != nil {
		return err
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		return err
	}
	m, ok := st.Sys().(*ext4.StatT)
	if !ok || !st.Mode().IsRegular() || st.Size() != 20480 || m.Ino != k.cold || m.Nlink == 0 {
		return control.ErrDenied
	}
	if _, err = f.Seek(16384, io.SeekStart); err != nil {
		return err
	}
	data := make([]byte, 4096)
	if _, err = io.ReadFull(f, data); err != nil {
		return err
	}
	if err = cachePage(12, 42, data); err != nil {
		return err
	}
	logf("GLENDA:COLD B fetched inode=%d volume=42 offset=16384 bytes=4096 A-link=none sha256=%x", k.cold, sha256.Sum256(data))
	k.cold = 0
	return nil
}
