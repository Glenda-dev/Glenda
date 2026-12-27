//go:build glenda

package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"fmt"

	"glenda/services/management/control"
	"glenda/services/network/network/stream"
)

// Only the signed B controller can drive the service's single stream slot.
// IDs refer to C's live Portal session, never to a Linux descriptor number.
func proxyCommand(op, id, value uint64) error {
	r, e := relay(op, value, id, nil)
	if e != nil || r != 0 {
		return fmt.Errorf("stream op=%d id=%d result=%d: %v", op, id, r, e)
	}
	return nil
}
func proxyOption(ctx context.Context, c *stream.Client, id uint64) error {
	v, e := relay(71, 0, id, nil)
	if e != nil {
		return e
	}
	if v == 0 {
		return nil
	}
	if v != 1 && v != 2 {
		return control.ErrInvalid
	}
	if e = c.SetNoDelay(ctx, id, v == 2); e != nil {
		return e
	}
	logf("GLENDA:PROXY tcp=%d nodelay=%d", id, v-1)
	return nil
}

func (k *keeperProgram) awaitSocket(ctx context.Context, c *stream.Client, op, id uint64) error {
	for {
		if op == 70 {
			if e := proxyOption(ctx, c, id); e != nil {
				return e
			}
		}
		r, e := relay(op, 0, id, nil)
		if e != nil {
			return e
		}
		if r > 0 {
			logf("GLENDA:PROXY state=%d tcp=%d handle=%d", op, id, r)
			return nil
		}
		if r != -11 {
			return fmt.Errorf("stream op=%d id=%d result=%d", op, id, r)
		}
		if event, e := k.advance(ctx); e != nil || event != 0 {
			return fmt.Errorf("stream op=%d event=%d: %v", op, event, e)
		}
	}
}

// PID 1 handles only the independent file checks and a completion barrier.
// Network bytes pass between the Portal stream and the IP service's loan.
func (k *keeperProgram) proxyRequest(ctx context.Context, c *stream.Client, id uint64, step int, cmd, req []byte, data *[8]byte) ([]byte, error) {
	if e := k.moveHTTP(ctx, 5, cmd); e != nil {
		return nil, e
	}
	if e := k.moveHTTP(ctx, 6, data[:]); e != nil {
		return nil, e
	}
	if step != 1 {
		addr, e := c.Peer(ctx, id)
		if e != nil || !addr.Addr().Is4() {
			return nil, fmt.Errorf("stream peer %v: %v", addr, e)
		}
		ip := addr.Addr().As4()
		peer := uint64(binary.BigEndian.Uint32(ip[:]))<<16 | uint64(addr.Port())
		if e = proxyCommand(66, id, peer); e != nil {
			return nil, e
		}
		logf("GLENDA:PROXY offer tcp=%d peer=%s", id, addr.String())
	}
	if n, e := relay(67, uint64(len(req)), id, req); e != nil || n != int64(len(req)) {
		return nil, fmt.Errorf("stream input n=%d: %v", n, e)
	}
	if step == 1 {
		if e := proxyCommand(69, id, 0); e != nil {
			return nil, e
		}
	}
	raw := make([]byte, 1024)
	used := 0
	for used < len(raw) {
		n, e := relay(68, uint64(len(raw)-used), id, raw[used:])
		if e != nil {
			return nil, e
		}
		if n > 0 {
			used += int(n)
			if end := bytes.Index(raw[:used], []byte("\r\n\r\n")); end >= 0 && used >= end+12 {
				return raw[:used], nil
			}
		} else if n != -11 {
			return nil, fmt.Errorf("stream drain n=%d", n)
		}
		if event, e := k.advance(ctx); e != nil || event != 0 {
			return nil, fmt.Errorf("stream response event=%d: %v", event, e)
		}
	}
	return nil, control.ErrInvalid
}
