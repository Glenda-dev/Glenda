package stream

import (
	"bufio"
	"context"
	"fmt"
	"io"
	"net"
	"net/http"
	"testing"
	"time"

	"glenda/services/management/system/node"
	"glenda/services/management/system/node/testnet"
	"glenda/services/network/portal"
)

func TestTCPContinuity(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 25*time.Second)
	defer cancel()
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	endpoints, nodes := testNodes(t, ctx, listener, false)
	client, err := endpoints[2].Bind(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if events, err := client.Poll(ctx, 0, Readable); err != nil || events != 0 {
		t.Fatal("idle listener", events, err)
	}
	peerSocket, err := net.DialTimeout("tcp", listener.Addr().String(), time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer peerSocket.Close()
	for {
		events, err := client.Poll(ctx, 0, Readable)
		if err != nil {
			t.Fatal(err)
		}
		if events == Readable {
			break
		}
		time.Sleep(time.Millisecond)
	}
	id, err := client.Accept(ctx, Nonblock)
	if err != nil {
		t.Fatal(err)
	}
	if address, err := client.Peer(ctx, id); err != nil || address.String() != peerSocket.LocalAddr().String() {
		t.Fatal(address, err)
	}
	for _, v := range []bool{true, false} {
		if err := client.SetNoDelay(ctx, id, v); err != nil {
			t.Fatal(err)
		}
	}
	if err := client.Close(ctx, id); err != nil {
		t.Fatal(err)
	}
	if _, err := client.Peer(ctx, id); err != portal.RemoteError(-5) {
		t.Fatal(err)
	}
	if err := client.Unbind(ctx); err != nil {
		t.Fatal(err)
	}
	old, err := net.DialTimeout("tcp", listener.Addr().String(), time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer old.Close()
	old.SetDeadline(time.Now().Add(15 * time.Second))
	var result [4]chan error
	for i := 1; i <= 3; i++ {
		result[i] = make(chan error, 1)
		go func() { result[i] <- endpoints[i].Run(ctx) }()
	}
	get := func(c net.Conn, path string) {
		if _, err := fmt.Fprintf(c, "GET %s HTTP/1.1\r\nHost: glenda\r\n\r\n", path); err != nil {
			t.Fatal(err)
		}
	}
	want := func(r *bufio.Reader, body string) {
		response, err := http.ReadResponse(r, &http.Request{Method: "GET"})
		if err != nil {
			t.Fatal(err)
		}
		got, err := io.ReadAll(response.Body)
		response.Body.Close()
		if err != nil || string(got) != body || response.StatusCode != 200 {
			t.Fatal(err, string(got))
		}
	}
	r := bufio.NewReader(old)
	get(old, "/first")
	get(old, "/next")
	if err := <-result[1]; err != nil {
		t.Fatal("A", err)
	}
	want(r, "Glenda-A\n")
	if err := endpoints[1].Review(ctx); err != nil {
		t.Fatal(err)
	}
	nodes[1].Close()
	want(r, "Glenda-B\n")
	fresh, err := net.DialTimeout("tcp", listener.Addr().String(), time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer fresh.Close()
	fresh.SetDeadline(time.Now().Add(5 * time.Second))
	get(fresh, "/new")
	want(bufio.NewReader(fresh), "Glenda-new\n")
	for _, ch := range result[2:] {
		if err := <-ch; err != nil {
			t.Fatal(err)
		}
	}
}

func TestStreamReceive(t *testing.T) {
	local, peer := net.Pipe()
	s := &socket{raw: local, changed: make(chan struct{})}
	defer s.stop()
	go s.pump()
	if _, status := s.receive(t.Context(), 32, Nonblock); status != again {
		t.Fatal("empty")
	}
	if _, err := peer.Write([]byte("pre")); err != nil {
		t.Fatal(err)
	}
	first, status := s.receive(t.Context(), 3, Peek|WaitAll)
	if status != 0 || string(first) != "pre" {
		t.Fatal(first, status)
	}
	first[0] = 'x'
	if _, err := peer.Write([]byte("fix")); err != nil {
		t.Fatal(err)
	}
	peer.Close()
	got, status := s.receive(t.Context(), 16, WaitAll)
	if status != 0 || string(got) != "prefix" {
		t.Fatal(got, status)
	}
	if data, status := s.receive(t.Context(), 1, 0); len(data) != 0 || status != 0 {
		t.Fatal("missing EOF")
	}
	if s.poll(Hangup|Readable) != uint64(Hangup|Readable) {
		t.Fatal("lost EOF readiness")
	}
}

func testNodes(t *testing.T, ctx context.Context, listener net.Listener, providerOnly bool) ([4]*Exercise, [4]*node.Node) {
	t.Helper()
	m := node.Three([16]byte{1})
	certs, roots := testnet.Certificates(t, node.ManifestName(m))
	f := new(testnet.Fabric)
	var endpoints [4]*Exercise
	var nodes [4]*node.Node
	for id := uint64(1); id <= 3; id++ {
		var in net.Listener
		if id == 3 {
			in = listener
		}
		x, err := NewExercise(id, in, t.Logf)
		if err != nil {
			t.Fatal(err)
		}
		if providerOnly {
			x.ProviderOnly()
		}
		n, err := node.Open(ctx, node.Config{Self: id, Manifest: m, RequireManifest: true, Fresh: true, Disk: new(testnet.Disk), Dial: f.Conn(id), Accept: f.Conn(id), Certificate: certs[id], Roots: roots, Business: x.Configure(portal.Config{}), Logf: t.Logf})
		if err != nil {
			t.Fatal(err)
		}
		x.Attach(n)
		endpoints[id] = x
		nodes[id] = n
		t.Cleanup(func() { n.Close() })
		t.Cleanup(func() { x.Close() })
	}
	for _, n := range nodes[1:] {
		for n.Status().Normal != 2 {
			select {
			case <-ctx.Done():
				t.Fatal(ctx.Err())
			case <-time.After(50 * time.Millisecond):
			}
		}
	}
	return endpoints, nodes
}
