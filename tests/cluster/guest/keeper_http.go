//go:build glenda

package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"fmt"
	"io"
	"time"

	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"glenda/services/network/network/stream"
)

type wireHTTP struct {
	direct           bool
	step             int
	id               uint64
	accept, send     stream.Receipt
	prefix, response []byte
	firstSize        int
}

func (w *wireHTTP) first(ctx context.Context, c *stream.Client) (uint64, error) {
	id, r, e := c.AcceptTracked(ctx, 0)
	if e != nil {
		return 0, e
	}
	w.id, w.accept = id, r
	return id, nil
}

// Cross the native/Linux loopback with an explicit request length. Only
// PID 1 consumes the control bytes; both HTTP messages remain unchanged.
func (k *keeperProgram) moveHTTP(ctx context.Context, op uint64, b []byte) error {
	for len(b) > 0 {
		n, e := relay(op, uint64(len(b)), 0, b)
		if e != nil {
			return e
		}
		if n > 0 && n <= int64(len(b)) {
			b = b[n:]
			continue
		}
		if n != -11 && n != -107 {
			return fmt.Errorf("wire op=%d n=%d", op, n)
		}
		if event, err := k.advance(ctx); err != nil || event != 0 {
			return fmt.Errorf("wire event=%d: %v", event, err)
		}
	}
	return nil
}

func wirePrefix(step int) string {
	path, bounds := "handoff", "0-7"
	if step == 1 {
		path, bounds = "renamed", "8-15"
	}
	return "GET /" + path + " HTTP/1.1\r\nHost: localhost\r\nRange: bytes=" + bounds + "\r\nX-Glenda: "
}

func (k *keeperProgram) exchangeHTTP(ctx context.Context, c *stream.Client, id uint64) ([]byte, error) {
	w := k.wire
	i := w.step
	if i > 2 || (i < 2) != (id == w.id) {
		return nil, control.ErrDenied
	}
	prefix := wirePrefix(i)
	req := make([]byte, len(prefix)+32+4)
	if n, e := c.Receive(ctx, id, stream.WaitAll, req); e != nil || n != len(req) {
		return nil, fmt.Errorf("HTTP input n=%d: %v", n, e)
	}
	if !bytes.HasPrefix(req, []byte(prefix)) || !bytes.HasSuffix(req, []byte("\r\n\r\n")) {
		return nil, control.ErrDenied
	}
	nonce := req[len(prefix) : len(req)-4]
	if _, e := hex.DecodeString(string(nonce)); e != nil {
		return nil, e
	}
	if i == 1 {
		if len(w.prefix) == 0 || !bytes.HasPrefix(req, w.prefix) {
			return nil, control.ErrDenied
		}
		var tail [1]byte
		if n, e := c.Receive(ctx, id, 0, tail[:]); n != 0 || e != io.EOF {
			return nil, fmt.Errorf("client half-close n=%d: %v", n, e)
		}
		logf("GLENDA:WIRE input tcp=%d prefix=%d eof=1", id, len(w.prefix))
	}
	cmd := []byte([]string{"before-A", "after--A", "confirm!"}[i])
	if i == 1 {
		cmd = append(cmd, k.replaced[:]...)
	}
	var raw []byte
	var data [8]byte
	var err error
	if w.direct {
		raw, err = k.proxyRequest(ctx, c, id, i, cmd, req, &data)
	} else {
		raw, err = k.forwardRequest(ctx, cmd, req, &data)
	}
	if err != nil {
		return nil, err
	}
	if !bytes.HasPrefix(raw, []byte("HTTP/1.1 206 ")) || !bytes.Contains(raw, []byte("\r\nX-Glenda: "+string(nonce)+"\r\n")) || !bytes.Equal(raw[len(raw)-8:], data[:]) || bytes.Index(raw, []byte("\r\n\r\n")) != len(raw)-12 {
		return nil, control.ErrInvalid
	}
	logf("GLENDA:WIRE message step=%d tcp=%d request=%x response=%x bytes=%d", i, id, sha256.Sum256(req), sha256.Sum256(raw), len(raw))
	if w.direct {
		// On sendfile the aio thread can finish the write before the
		// worker has handled EOF. Keep PID 1 behind its barrier until
		// the worker has retired this stream and its final options.
		if i == 1 {
			if err = k.awaitSocket(ctx, c, 70, id); err != nil {
				return nil, err
			}
		}
		if err = k.moveHTTP(ctx, 5, []byte("verified")); err != nil {
			return nil, err
		}
		var verified [8]byte
		if err = k.moveHTTP(ctx, 6, verified[:]); err != nil || verified != data {
			return nil, fmt.Errorf("file confirmation: %v", err)
		}
		if i != 1 {
			if err = proxyOption(ctx, c, id); err != nil {
				return nil, err
			}
		}
		if i == 2 {
			if err = k.awaitSocket(ctx, c, 70, id); err != nil {
				return nil, err
			}
		}
	}
	w.response = raw
	w.step++
	return data[:], nil
}

func (k *keeperProgram) answer(ctx context.Context, c *stream.Client, id uint64, data []byte) error {
	if k.wire == nil {
		return sendAnswer(ctx, c, id, data)
	}
	w := k.wire
	if !bytes.HasSuffix(w.response, data) {
		return control.ErrInvalid
	}
	if w.step == 1 {
		r, e := c.SubmitSend(ctx, id, w.response)
		if e != nil {
			return e
		}
		w.send, w.firstSize = r, len(w.response)
		// Wait for the external client to receive the first complete
		// response, then look without consuming the next request prefix.
		w.prefix = make([]byte, len(wirePrefix(1))+16)
		if n, e := c.Receive(ctx, id, stream.WaitAll|stream.Peek, w.prefix); e != nil || n != len(w.prefix) || !bytes.HasPrefix(w.prefix, []byte(wirePrefix(1))) {
			return fmt.Errorf("C peek n=%d: %v", n, e)
		}
		logf("GLENDA:WIRE peek tcp=%d bytes=%d digest=%x epoch=%d accept=%d send=%d", id, len(w.prefix), sha256.Sum256(w.prefix), r.Operation().Epoch, w.accept.Operation().Serial, r.Operation().Serial)
		return nil
	}
	return sendAnswer(ctx, c, id, w.response)
}

func (k *keeperProgram) checkHTTP(ctx context.Context) error {
	w := k.wire
	if k.cpu.link != nil || k.cpu.n.Association(1) != nil {
		return control.ErrDenied
	}
	for _, op := range []struct {
		r    stream.Receipt
		want uint64
	}{{w.accept, w.id}, {w.send, uint64(w.firstSize)}} {
		for n := 0; n < 2; {
			result, e := op.r.Check(ctx)
			if e == stream.ErrAgain {
				select {
				case <-ctx.Done():
					return ctx.Err()
				case <-time.After(time.Millisecond):
					continue
				}
			}
			if e != nil || result != op.want {
				return fmt.Errorf("wire check result=%d want=%d: %v", result, op.want, e)
			}
			n++
		}
		logf("GLENDA:WIRE check epoch=%d op=%d value=%d checks=2", op.r.Operation().Epoch, op.r.Operation().Serial, op.want)
	}
	o := &k.cpu.trial.owner
	o.mu.Lock()
	defer o.mu.Unlock()
	for i, state := range []m.Outcome{m.Woken, m.Expired} {
		r := o.rows[i+2].Registration
		for range 2 {
			got, key, e := o.queues.Settle(r.Waiter, m.Pending)
			if e != nil || got != state || key != r.Key {
				return control.ErrDenied
			}
		}
		logf("GLENDA:WIRE wait op=%d state=%d checks=2", r.Generation, state)
	}
	return nil
}

func (k *keeperProgram) forwardRequest(ctx context.Context, cmd, req []byte, data *[8]byte) ([]byte, error) {
	msg := binary.LittleEndian.AppendUint16(cmd, uint16(len(req)))
	if err := k.moveHTTP(ctx, 5, append(msg, req...)); err != nil {
		return nil, err
	}
	var size [2]byte
	if err := k.moveHTTP(ctx, 6, size[:]); err != nil {
		return nil, err
	}
	n := binary.LittleEndian.Uint16(size[:])
	if n < 32 || n > 1024 {
		return nil, control.ErrInvalid
	}
	raw := make([]byte, n)
	if err := k.moveHTTP(ctx, 6, raw); err != nil {
		return nil, err
	}
	if err := k.moveHTTP(ctx, 6, data[:]); err != nil {
		return nil, err
	}
	return raw, nil
}
