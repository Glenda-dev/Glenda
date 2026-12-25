package vfs

import (
	"context"
	"io"
	"io/fs"
	"strings"
	"testing"
)

type testNode struct {
	id       uint32
	mode     fs.FileMode
	data     string
	children map[string]*testNode
	reads    int
	gate     chan struct{}
}

func (n *testNode) Inode() uint32           { return n.id }
func (n *testNode) Mode() fs.FileMode       { return n.mode }
func (n *testNode) Size() int64             { return int64(len(n.data)) }
func (n *testNode) Owner() (uint32, uint32) { return 1, 2 }
func (n *testNode) Lookup(_ context.Context, name string) (Node, error) {
	if child := n.children[name]; child != nil {
		return child, nil
	}
	return nil, fs.ErrNotExist
}
func (n *testNode) ReadLink(context.Context) (string, error) { return n.data, nil }
func (n *testNode) ReadPages(_ context.Context, p []byte, off int64) (int, error) {
	n.reads++
	if n.gate != nil {
		n.gate <- struct{}{}
		<-n.gate
	}
	return copy(p, n.data[off:]), nil
}

func fixture(t *testing.T) (*Volume, *testNode) {
	file := &testNode{id: 4, mode: 0550, data: "abcdef"}
	jail := &testNode{id: 3, mode: fs.ModeDir | 0711, children: map[string]*testNode{
		"file": file, "alias": file,
		"abs":  {id: 5, mode: fs.ModeSymlink, data: "/file"},
		"rel":  {id: 6, mode: fs.ModeSymlink, data: "../../file"},
		"loop": {id: 7, mode: fs.ModeSymlink, data: "loop"},
	}}
	root := &testNode{id: 2, mode: fs.ModeDir | 0755, children: map[string]*testNode{
		"jail": jail, "file": {id: 8, mode: 0555, data: "outside"},
		"locked": {id: 9, mode: fs.ModeDir | 0700},
	}}
	vol, err := NewVolume(root)
	if err != nil {
		t.Fatal(err)
	}
	return vol, file
}

func TestResolve(t *testing.T) {
	ctx := t.Context()
	vol, _ := fixture(t)
	v := vol.View(false)
	c := Credentials{UID: 3, Groups: []uint32{2}}
	d, err := v.Directory(ctx, c, nil, "/jail")
	if err != nil {
		t.Fatal(err)
	}
	jail, err := v.Restrict(d)
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"abs", "rel", "../file", "///./file"} {
		info, err := jail.Walk(ctx, c, nil, name, Resolve{})
		if err != nil || info.Inode != 4 {
			t.Fatal(name, info.Inode, err)
		}
	}
	if _, err := jail.Walk(ctx, c, d, "../file", Resolve{}); err != fs.ErrPermission {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		name string
		opt  Resolve
		want error
	}{
		{"jail/loop", Resolve{}, ErrLoop}, {"jail/abs", Resolve{NoFollow: true}, ErrLoop},
		{"jail/rel", Resolve{NoSymlinks: true}, ErrLoop}, {"jail/file/", Resolve{}, ErrNotDir},
		{"locked/../file", Resolve{}, fs.ErrPermission}, {"file/..", Resolve{}, ErrNotDir},
		{"file\x00", Resolve{}, fs.ErrInvalid}, {strings.Repeat("a", 256), Resolve{}, ErrTooLong},
	} {
		if _, err := v.Open(ctx, c, nil, tc.name, Read, tc.opt); err != tc.want {
			t.Fatal(tc, err)
		}
	}
	if _, err := v.Open(ctx, Credentials{}, d, "file", Read, Resolve{}); err != fs.ErrPermission {
		t.Fatal(err)
	}
	if _, err := v.Open(ctx, c, d, "file", Write, Resolve{}); err != ErrReadOnly {
		t.Fatal(err)
	}
	m, err := v.Attach(ctx, c, "/jail", vol, true)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := m.Open(ctx, c, nil, "/jail/file", Execute, Resolve{}); err != fs.ErrPermission {
		t.Fatal(err)
	}
	if _, err := m.Walk(ctx, c, nil, "/jail", Resolve{NoCrossMount: true}); err != fs.ErrPermission {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		view *View
		path string
		ino  uint32
	}{
		{v, "/jail/file", 4}, {m, "/jail/file", 8}, {m, "/jail/../file", 8},
	} {
		info, err := tc.view.Walk(ctx, c, nil, tc.path, Resolve{})
		if err != nil || info.Inode != tc.ino {
			t.Fatal(info.Inode, err)
		}
	}
}

func TestOpenLifetime(t *testing.T) {
	ctx := t.Context()
	vol, node := fixture(t)
	v := vol.View(false)
	open := func(name string) *File {
		f, err := v.Open(ctx, Credentials{UID: 1}, nil, name, Read, Resolve{})
		if err != nil {
			t.Fatal(err)
		}
		return f
	}
	f := open("/jail/file")
	dup, err := f.Acquire()
	if err != nil {
		t.Fatal(err)
	}
	defer dup.Close()
	node.gate = make(chan struct{})
	done := make(chan error)
	go func() {
		var b [2]byte
		_, err := f.Read(ctx, b[:])
		if string(b[:]) != "ab" {
			t.Error(b)
		}
		done <- err
	}()
	<-node.gate
	if f.Close() != nil || f.Close() != fs.ErrClosed {
		t.Fatal("close")
	}
	if _, err := f.Acquire(); err != fs.ErrClosed {
		t.Fatal(err)
	}
	node.gate <- struct{}{}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	node.gate = nil
	var b [5]byte
	if n, err := dup.ReadAt(ctx, b[:], 0); n != 5 || err != nil || string(b[:]) != "abcde" {
		t.Fatal(n, err, b)
	}
	if n, err := dup.Read(ctx, b[:]); n != 4 || err != io.EOF || string(b[:n]) != "cdef" {
		t.Fatal(n, err, b)
	}
	if off, err := dup.Seek(0, io.SeekCurrent); off != 6 || err != nil {
		t.Fatal(off, err)
	}
	alias := open("/jail/alias")
	defer alias.Close()
	if _, err := alias.Read(ctx, b[:]); err != nil || string(b[:]) != "abcde" || node.reads != 1 {
		t.Fatal(err, b, node.reads)
	}
	cancelled, cancel := context.WithCancel(ctx)
	cancel()
	if _, err := alias.Read(cancelled, b[:]); err != context.Canceled {
		t.Fatal(err)
	}
}
