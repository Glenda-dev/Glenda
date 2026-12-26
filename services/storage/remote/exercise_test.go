package remote

import (
	"bufio"
	"context"
	"fmt"
	"glenda/services/management/control"
	"glenda/services/management/system/node"
	"glenda/services/management/system/node/testnet"
	"glenda/services/network/network/stream"
	"glenda/services/network/portal"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"sync/atomic"
	"testing"
	"time"
)

type pendingImport struct{ sealed, finished atomic.Bool }

func (p *pendingImport) CloseGate(control.Peer, uint64) error { p.sealed.Store(true); return nil }
func (p *pendingImport) Inventory(a control.Peer, gate uint64) (uint64, []control.Blocker, error) {
	if !p.sealed.Load() {
		return 0, nil, control.ErrDenied
	}
	if p.finished.Load() {
		return 2, nil, nil
	}
	return 1, []control.Blocker{{Object: control.Ref{ID: control.ID{Issuer: a.Boot, Serial: 3}}, Owner: a, Family: control.Branch, Reason: control.Hardware, Generation: 1}}, nil
}

func TestTLSVolume(t *testing.T)          { exercise(t, false, false) }
func TestCombinedWithdrawal(t *testing.T) { exercise(t, true, false) }

func TestTLSHandles(t *testing.T) { exercise(t, false, true) }

func exercise(t *testing.T, withTCP, handles bool) {
	if _, err := exec.LookPath("mkfs.ext4"); err != nil {
		t.Skip("requires mkfs.ext4")
	}
	temp := t.TempDir()
	input := make([]byte, 20480)
	for i := range input {
		input[i] = byte(i % 251)
	}
	for name, data := range map[string][]byte{"input": input, "handoff": slices.Repeat([]byte{'a'}, 4096)} {
		if err := os.WriteFile(filepath.Join(temp, name), data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	certs, roots := testnet.Certificates(t, node.ManifestName(node.Three([16]byte{1})))
	f := new(testnet.Fabric)
	var nodes [4]*node.Node
	var listener net.Listener
	var connections [4]*stream.Exercise
	var tcpDone [4]chan error
	if withTCP {
		var err error
		listener, err = net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			t.Fatal(err)
		}
	}
	var drives [4]testnet.Disk
	var tasks [4]*Exercise
	var vols [4]*os.File
	pending := new(pendingImport)
	ctx, cancel := context.WithTimeout(t.Context(), 35*time.Second)
	defer cancel()
	for id := uint64(1); id <= 3; id++ {
		v, err := os.CreateTemp(t.TempDir(), "device")
		if err != nil {
			t.Fatal(err)
		}
		defer v.Close()
		vols[id] = v
		if err = v.Truncate(DataStart + DataBytes); err != nil {
			t.Fatal(err)
		}
		if id == 3 {
			args := []string{"-q", "-F", "-b", "4096"}
			if handles {
				args = append(args, "-N65536", "-G2", "-O", "^orphan_file,^metadata_csum_seed")
			}
			args = append(args, "-E", "offset=33554432,lazy_itable_init=0,lazy_journal_init=0", "-d", temp, v.Name(), "57344")
			out, err := exec.Command("mkfs.ext4", args...).CombinedOutput()
			if err != nil {
				t.Fatal(err, string(out))
			}
		}
		x, err := NewExercise(id, v, t.Logf)
		if err != nil {
			t.Fatal(err)
		}
		if handles {
			x.EnableHandles()
		}
		if !withTCP {
			x.EnableReadView()
		}
		if id == 2 {
			if err = x.Register("delayed-import", pending); err != nil {
				t.Fatal(err)
			}
		}
		business := portal.Config{}
		if withTCP {
			var local net.Listener
			if id == 3 {
				local = listener
			}
			service, err := stream.NewExercise(id, local, t.Logf)
			if err != nil {
				t.Fatal(err)
			}
			defer service.Close()
			if err = x.Register("streams", service); err != nil {
				t.Fatal(err)
			}
			connections[id] = service
			business = service.Configure(business)
		}
		n, err := node.Open(ctx, node.Config{Self: id, Manifest: node.Three([16]byte{1}), Fresh: true, Disk: &drives[id], Dial: f.Conn(id), Accept: f.Conn(id), Certificate: certs[id], Roots: roots, Business: x.Configure(business), Logf: t.Logf})
		if err != nil {
			t.Fatal(err)
		}
		x.Attach(n)
		if withTCP {
			connections[id].Attach(n)
		}
		nodes[id] = n
		tasks[id] = x
		defer n.Close()
	}
	for _, n := range nodes[1:] {
		if err := n.WaitReady(ctx); err != nil {
			t.Fatal(err)
		}
	}
	out, err := tasks[2].ReadInput(ctx)
	if err != nil || !slices.Equal(input, out) {
		t.Fatal("input", len(out), err)
	}
	reader, err := tasks[2].OpenBlocks(ctx, true)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = reader.WriteAt([]byte{0}, 0); err == nil {
		t.Fatal("read-only volume accepted write")
	}
	if _, err = tasks[2].OpenBlocks(ctx, false); err == nil {
		t.Fatal("B acquired before decision")
	}
	if _, err = reader.ReadAt(make([]byte, 65536), 0); err != nil {
		t.Fatal(err)
	}
	if !withTCP {
		checkReadView(t, ctx, tasks, reader)
	}
	var client net.Conn
	var old *bufio.Reader
	expect := func(r *bufio.Reader, text string) {
		res, err := http.ReadResponse(r, &http.Request{Method: "GET"})
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		p, err := io.ReadAll(res.Body)
		if err != nil || string(p) != text {
			t.Fatal(err, string(p))
		}
	}
	if withTCP {
		client, err = net.DialTimeout("tcp", listener.Addr().String(), time.Second)
		if err != nil {
			t.Fatal(err)
		}
		defer client.Close()
		client.SetDeadline(time.Now().Add(25 * time.Second))
		old = bufio.NewReader(client)
		for i := 1; i <= 3; i++ {
			tcpDone[i] = make(chan error, 1)
			go func() { tcpDone[i] <- connections[i].Run(ctx) }()
		}
		if _, err = fmt.Fprint(client, "GET /first HTTP/1.1\r\nHost: glenda\r\n\r\n"); err != nil {
			t.Fatal(err)
		}
	}
	type done struct {
		id  int
		err error
	}
	result := make(chan done, 3)
	for i := 1; i <= 3; i++ {
		go func() { result <- done{i, tasks[i].Run(ctx)} }()
	}
	for range 3 {
		r := <-result
		if r.err != nil {
			t.Fatal(r.id, r.err)
		}
		if r.id == 1 {
			if err := tasks[2].WaitTransferred(ctx); err != nil {
				t.Fatal("activation", err)
			}
			if withTCP {
				if err := <-tcpDone[1]; err != nil {
					t.Fatal(err)
				}
				expect(old, "Glenda-A\n")
			}
			if _, err = reader.ReadAt(make([]byte, 16), 0); err == nil {
				t.Fatal("old reader grant survived")
			}
			if err = reader.Close(); err != nil {
				t.Fatal(err)
			}
			if err := tasks[1].Review(ctx); err != control.ErrAgain || !pending.sealed.Load() {
				t.Fatal("missed pending import", err)
			}
			pending.finished.Store(true)
			if err := tasks[1].Review(ctx); err != nil {
				t.Fatal("review", err)
			}
			nodes[1].Close()
			if withTCP {
				if _, err = fmt.Fprint(client, "GET /next HTTP/1.1\r\nHost: glenda\r\n\r\n"); err != nil {
					t.Fatal(err)
				}
				expect(old, "Glenda-B\n")
				fresh, err := net.DialTimeout("tcp", listener.Addr().String(), time.Second)
				if err != nil {
					t.Fatal(err)
				}
				defer fresh.Close()
				fresh.SetDeadline(time.Now().Add(5 * time.Second))
				if _, err = fmt.Fprint(fresh, "GET /new HTTP/1.1\r\nHost: glenda\r\n\r\n"); err != nil {
					t.Fatal(err)
				}
				expect(bufio.NewReader(fresh), "Glenda-new\n")
				for _, ch := range tcpDone[2:] {
					if err := <-ch; err != nil {
						t.Fatal(err)
					}
				}
			}
		}
	}
	file, err := os.CreateTemp(t.TempDir(), "volume")
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	if _, err = io.Copy(file, io.NewSectionReader(vols[3], DataStart, DataBytes)); err != nil {
		t.Fatal(err)
	}
	if out, err = exec.Command("e2fsck", "-fn", file.Name()).CombinedOutput(); err != nil {
		t.Fatal(err, string(out))
	}
	original := "/handoff"
	if handles {
		original = "/renamed"
		if out, err = exec.Command("debugfs", "-R", "cat /handoff", file.Name()).Output(); err != nil || string(out) != newData {
			t.Fatal(err, string(out))
		}
	}
	if out, err = exec.Command("debugfs", "-R", "cat "+original, file.Name()).Output(); err != nil || len(out) != 4096 || string(out[:16]) != "Glenda-AGlenda-B" {
		t.Fatal(err, len(out))
	}
}
