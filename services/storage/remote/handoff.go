package remote

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
	"os"
	"slices"
	"time"

	"github.com/diskfs/go-diskfs/filesystem/ext4"
	"glenda/services/fs/vfs"
	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// This schema covers one preallocated, still-linked, regular /handoff file.
// It does not describe arbitrary mappings, deleted inodes or writeback caches.
// LE layout: magic, inode, shared offset, file size, ext4 UUID, file digest.
const recordBytes = 72

var markerA = []byte("Glenda-A")
var markerB = []byte("Glenda-B")

func validRecord(b []byte) bool {
	return len(b) == recordBytes && string(b[:4]) == "GEO1" && le.Uint32(b[4:]) != 0 && le.Uint64(b[8:]) == uint64(len(markerA)) && le.Uint64(b[16:]) == 4096
}

func state(c *Client, write []byte, offset int64) ([]byte, []byte, error) {
	fs, err := c.Mount()
	if err != nil {
		return nil, nil, err
	}
	defer fs.Close()
	f, err := fs.OpenFile("/handoff", os.O_RDWR)
	if err != nil {
		return nil, nil, err
	}
	defer f.Close()
	stat, err := f.Stat()
	if err != nil {
		return nil, nil, err
	}
	meta, ok := stat.Sys().(*ext4.StatT)
	if !ok || !stat.Mode().IsRegular() || stat.Size() != 4096 || meta.Ino == 0 || meta.Nlink == 0 {
		return nil, nil, control.ErrInvalid
	}
	if len(write) != 0 {
		if _, err = f.Seek(offset, io.SeekStart); err != nil {
			return nil, nil, err
		}
		if n, err := f.Write(write); err != nil || n != len(write) {
			return nil, nil, fmt.Errorf("ext4 write %d: %v", n, err)
		}
		if err = c.Sync(); err != nil {
			return nil, nil, err
		}
	}
	if _, err = f.Seek(0, io.SeekStart); err != nil {
		return nil, nil, err
	}
	data := make([]byte, 4096)
	if _, err = io.ReadFull(f, data); err != nil {
		return nil, nil, err
	}
	b := le.AppendUint32([]byte("GEO1"), meta.Ino)
	b = le.AppendUint64(b, uint64(offset)+uint64(len(write)))
	b = le.AppendUint64(b, uint64(len(data)))
	uuid := make([]byte, 16)
	if _, err = c.ReadAt(uuid, 1024+104); err != nil {
		return nil, nil, err
	}
	b = append(b, uuid...)
	digest := sha256.Sum256(data)
	return append(b, digest[:]...), data, nil
}

func (x *Exercise) source(ctx context.Context) error {
	x.mu.Lock()
	x.transferring = true
	x.mu.Unlock()
	if err := x.wait(ctx, func() bool { x.mu.Lock(); defer x.mu.Unlock(); return x.external == 0 }); err != nil {
		return err
	}
	c, err := x.bind(ctx, x.binding(1, 40, false))
	if err != nil {
		return fmt.Errorf("A bind: %w", err)
	}
	defer c.Close()
	start := control.Request{Method: 20, Op: x.op, Object: x.mount, Expected: 7, Transfer: x.transfer}
	x.mu.Lock()
	err = x.owner.Start(start)
	x.mu.Unlock()
	if err != nil {
		return err
	}
	if _, err = x.rpc(ctx, 2, start); err != nil {
		return err
	}
	var record []byte
	var ino uint64
	if x.handles {
		record, ino, err = x.stageHandles(c)
		if err != nil {
			return fmt.Errorf("A open descriptions: %w", err)
		}
	} else {
		var data []byte
		record, data, err = state(c, markerA, 0)
		if err != nil {
			return fmt.Errorf("A ext4: %w", err)
		}
		if !slices.Equal(data[:len(markerA)], markerA) {
			return control.ErrInvalid
		}
		ino = uint64(le.Uint32(record[4:]))
	}
	x.mu.Lock()
	pause := time.Now()
	x.sealed = true
	err = x.owner.Stop(x.op)
	x.mu.Unlock()
	if err != nil {
		return err
	}
	a := x.node().Association(2)
	if a == nil {
		return portal.ErrClosed
	}
	token, err := a.Copy(ctx, portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(x.op), Remaining: portal.Unlimited}, x.rangeTransfer(), record)
	if err != nil {
		return fmt.Errorf("snapshot: %w", err)
	}
	block := control.Request{Method: 21, Object: x.mount, Expected: 7, Op: x.op, Data: control.Token(token), Bytes: uint64(len(record))}
	if _, err = x.rpc(ctx, 2, block); err != nil {
		return err
	}
	final := control.Request{Method: 22, Object: x.mount, Expected: 7, Op: x.op, Count: 1, Total: uint64(len(record)), Digest: sha256.Sum256(record)}
	prepared, err := x.rpc(ctx, 2, final)
	if err != nil {
		return err
	}
	x.mu.Lock()
	err = x.owner.TargetPrepared(x.peers[2], final, prepared)
	x.mu.Unlock()
	if err != nil {
		return err
	}
	seal := control.Request{Method: 30, Object: x.volume, Expected: 40, Op: x.op, Mount: x.mount, MountGen: 7, Next: x.peers[2]}
	s, err := x.rpc(ctx, 3, seal)
	if err != nil {
		return err
	}
	if s.Phase != control.NoWriter || s.Generation != 41 {
		return control.ErrDenied
	}
	// Probe a real old-generation mutation boundary without changing data.
	if err = c.Sync(); err != portal.RemoteError(-5) {
		return fmt.Errorf("old flush rejection: %v", err)
	}
	x.mu.Lock()
	x.phase = control.Draining
	decision, err := x.owner.Decide(x.op, control.Commit)
	x.mu.Unlock()
	if err != nil {
		return err
	}
	if _, err = x.rpc(ctx, 3, decision); err != nil {
		return err
	}
	if _, err = x.rpc(ctx, 2, decision); err != nil {
		return err
	}
	x.logf("GLENDA:HANDOFF A COMMIT old-flush=denied inode=%d offset=%d", ino, len(markerA))
	query := control.Request{Method: 7, Object: x.volume, Expected: 41, Op: x.op, Family: control.Storage}
	var queryErr error
	if err = x.wait(ctx, func() bool {
		s, queryErr = x.rpc(ctx, 3, query)
		return queryErr != nil || s.Phase == control.Active && s.Generation == 42 && s.Peer == x.peers[2]
	}); err != nil {
		return err
	}
	if queryErr != nil {
		return queryErr
	}
	x.mu.Lock()
	x.phase = control.Settled
	x.ready = true
	x.mu.Unlock()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-x.done:
	}
	// Independently re-read B's durable acceptance. This also covers
	// late completion records and avoids inferring readiness from C alone.
	check, err := x.rpc(ctx, 2, control.Request{Method: 7, Object: x.mount, Expected: 7, Op: x.op, Family: control.Ownership})
	if err != nil {
		return err
	}
	if check.Phase != control.Active || check.Generation != 8 || check.Peer != x.peers[2] {
		return control.ErrDenied
	}
	x.ep.meter.pause.Store(uint64(time.Since(pause)))
	x.logf("GLENDA:HANDOFF A ready-to-stop volume-only")
	return nil
}

func (x *Exercise) target(ctx context.Context) error {
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-x.accepted:
	}
	x.mu.Lock()
	record := slices.Clone(x.block)
	x.mu.Unlock()
	if !x.fileRecord(record) {
		return control.ErrInvalid
	}
	grant := control.Request{Method: 31, Op: x.op, Object: x.volume, Expected: 41, Mount: x.mount, MountGen: 8}
	s, err := x.rpc(ctx, 3, grant)
	if err != nil {
		return err
	}
	if s.Generation != 42 || s.Phase != control.Active || s.Peer != x.peers[2] {
		return control.ErrDenied
	}
	c, err := x.bind(ctx, x.binding(2, 42, false))
	if err != nil {
		return err
	}
	defer c.Close()
	var handles *vfs.Writable
	var offset int64
	if x.handles {
		handles, err = vfs.AdoptWritable(c, record)
		if err != nil {
			return fmt.Errorf("B adopt descriptions: %w", err)
		}
	} else {
		offset = int64(le.Uint64(record[8:]))
		recovered, data, err := state(c, nil, offset)
		if err != nil {
			return fmt.Errorf("B ext4: %w", err)
		}
		if !slices.Equal(recovered, record) || !slices.Equal(data[:len(markerA)], markerA) {
			return control.ErrInvalid
		}
	}
	x.mu.Lock()
	x.phase = control.Active
	x.ready = true
	_, err = x.owner.Activate(x.op)
	x.mu.Unlock()
	if err != nil {
		return err
	}
	done := control.Request{Method: 24, Object: x.mount, Expected: 7, Op: x.op, NewGen: 8, Digest: sha256.Sum256(record)}
	var sendErr error
	if err = x.wait(ctx, func() bool {
		s, sendErr = x.rpc(ctx, 1, done)
		return sendErr == nil || !isAgain(sendErr)
	}); err != nil {
		return err
	}
	if errors.Is(sendErr, portal.ErrUnknown) {
		// A may stop after recording method 24 but before the answer arrives.
		// B already holds the committed responsibility and C's new grant.
		// Never roll back either. A alone decides whether its report settled.
		x.logf("GLENDA:HANDOFF B method=24 reply unknown; retained COMMIT")
	} else if sendErr != nil {
		return sendErr
	} else if s.Phase != control.Settled {
		return control.ErrDenied
	}
	x.logf("GLENDA:HANDOFF B active mount=8 volume=42 waiting-for-A")
	close(x.transferred)
	if err = x.observeWithdrawal(ctx); err != nil {
		return fmt.Errorf("B withdrawal: %w", err)
	}
	// Only the old source's control transport needs faster probes. Change
	// it after observing A's durable decision. Leave B/C and later boots alone.
	// This is an optional latency hint. Quorum and both original results
	// must still be confirmed below even after a transport failure.
	if a := x.node().Association(1); a != nil && control.Peer(a.Peer()) == x.peers[1] {
		if a.SetPeerTimeout(3*time.Second) == nil {
			x.logf("GLENDA:HANDOFF B source=%d peer-timeout-ms=3000", a.Peer().Boot)
		}
	}
	if err = x.wait(ctx, func() bool { return x.node().Association(1) == nil && x.node().Status().Valid }); err != nil {
		return err
	}
	// The exercise specifically proves that the remaining members can
	// obtain a new quorum after A disconnects. Require a new read.
	if err = x.node().WaitFresh(ctx); err != nil {
		return err
	}
	if x.node().Association(1) != nil {
		return control.ErrAgain
	}
	// Both surviving authorities must answer the original operation
	// independently. Neither lookup consults A or reconstructs ownership
	// from a directory hint.
	query := control.Request{Method: 7, Op: x.op, Object: x.mount, Expected: 7, Family: control.Ownership}
	x.mu.Lock()
	owner, err := x.owner.Handle(x.peers[2], query)
	x.mu.Unlock()
	if err != nil {
		return err
	}
	local, err := control.ParseState(owner)
	if err != nil || local.Peer != x.peers[2] || local.Phase != control.Active || local.Generation != 8 {
		return control.ErrDenied
	}
	query.Object, query.Expected, query.Family = x.volume, 41, control.Storage
	current, err := x.rpc(ctx, 3, query)
	if err != nil {
		return err
	}
	if current.Peer != x.peers[2] || current.Phase != control.Active || current.Generation != 42 {
		return control.ErrDenied
	}
	x.logf("GLENDA:HANDOFF B old-result mount=%d volume=%d", local.Generation, current.Generation)
	if x.handles {
		return x.finishHandles(c, handles)
	}
	if _, _, err = state(c, markerB, offset); err != nil {
		return err
	}
	verified, contents, err := state(c, nil, offset+int64(len(markerB)))
	if err != nil {
		return err
	}
	if !slices.Equal(contents[:len(markerA)], markerA) || !slices.Equal(contents[offset:offset+int64(len(markerB))], markerB) || !slices.Equal(verified[4:8], record[4:8]) || !slices.Equal(verified[24:40], record[24:40]) {
		return control.ErrInvalid
	}
	x.logf("GLENDA:HANDOFF B A-disconnected ext4 read-write-sync-reopen inode=%d offset=%d", le.Uint32(verified[4:]), le.Uint64(verified[8:]))
	return nil
}
func isAgain(err error) bool { return errors.Is(err, portal.RemoteError(-11)) }
