package nginx

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net"
	"testing"
	"testing/fstest"
	"time"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// Keep the sender's observation identical on both sides of the external
// effect. Only the independent TCP receiver can distinguish these cuts.
type ambiguousWrite struct {
	Streams
	wire      *net.TCPConn
	committed bool
	calls     int
	writeErr  error
}

func (w *ambiguousWrite) TrySend(_ context.Context, _ uint64, data []byte) (int, error) {
	w.calls++
	if w.committed {
		_, w.writeErr = w.wire.Write(data)
	}
	return 0, portal.RemoteError(-20)
}

func TestExternalWriteAmbiguous(t *testing.T) {
	for _, commit := range []bool{false, true} {
		name := "before"
		if commit {
			name = "after"
		}
		t.Run(name, func(t *testing.T) {
			listener, err := net.ListenTCP("tcp4", &net.TCPAddr{IP: net.IPv4(127, 0, 0, 1)})
			if err != nil {
				t.Fatal(err)
			}
			defer listener.Close()
			deadline := time.Now().Add(5 * time.Second)
			if err = listener.SetDeadline(deadline); err != nil {
				t.Fatal(err)
			}
			remote, err := net.DialTimeout("tcp4", listener.Addr().String(), time.Second)
			if err != nil {
				t.Fatal(err)
			}
			defer remote.Close()
			writer, err := listener.AcceptTCP()
			if err != nil {
				t.Fatal(err)
			}
			defer writer.Close()
			if err = remote.SetDeadline(deadline); err != nil {
				t.Fatal(err)
			}
			if err = writer.SetDeadline(deadline); err != nil {
				t.Fatal(err)
			}
			tcp := &ambiguousWrite{wire: writer, committed: commit}
			s, err := New(Config{Local: 2, Admit: func() bool { return true }, Log: t.Logf, Peer: func(n uint64) uint64 { return n + 10 }, Master: 2, Worker: 3, Machine: 62})
			if err != nil {
				t.Fatal(err)
			}
			if err = s.Provide(fstest.MapFS{}, tcp); err != nil {
				t.Fatal(err)
			}
			a := &s.authority
			a.evacuating = true
			d := &descriptor{kind: conn, id: 9}
			fd := a.install(d).value
			a.onAccept(d)
			payload := []byte("one response prefix")
			op := operation{identity: identity{3, 3, Socket}, method: 9, sender: 1, arg: [7]uint64{fd}, in: payload}
			for _, tid := range []uint64{3, 3, 5} {
				op.tid = tid
				if r := a.execute(t.Context(), op); r.code != 5 || r.value != 0 {
					t.Fatal("ambiguous prefix advanced", r)
				}
			}
			if tcp.calls != 1 || tcp.writeErr != nil || d.sent != 0 || !a.uncertain.Load() {
				t.Fatal("unconfirmed prefix was retried or reported", tcp.calls, tcp.writeErr, d.sent)
			}
			if err = writer.CloseWrite(); err != nil {
				t.Fatal(err)
			}
			got, err := io.ReadAll(remote)
			if !commit {
				payload = nil
			}
			if err != nil || !bytes.Equal(got, payload) {
				t.Fatal("receiver", err, string(got))
			}
			mv := Movement{s: s}
			mv.finished.Store(true)
			peer := control.Peer{Node: 1, Boot: 11}
			if err = mv.CloseGate(peer, 11); err != nil {
				t.Fatal(err)
			}
			if _, blocks, e := mv.Inventory(peer, 11); e != nil || len(blocks) == 0 || !errors.Is(a.release(), control.ErrDenied) {
				t.Fatal("retirement must be vetoed", blocks, e)
			}
			t.Logf("receiver=%d submissions=%d announced=%d retirement=veto", len(got), tcp.calls, d.sent)
		})
	}
}
