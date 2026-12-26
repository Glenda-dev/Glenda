// Package vfs owns immutable mount views and open file descriptions.
// Writable mounts require an exclusive disk grant. Session bindings supply
// authenticated credentials.
package vfs

import (
	"context"
	"errors"
	"io/fs"
	"maps"
	"slices"
	"strings"
)

var (
	ErrLoop     = errors.New("too many symbolic links")
	ErrNotDir   = errors.New("directory required")
	ErrTooLong  = errors.New("path too long")
	ErrReadOnly = errors.New("read-only volume")
)

// Node is an authorized backend reference with immutable metadata.
// Lookup takes one component and must never follow the final link.
type Node interface {
	Inode() uint32
	Mode() fs.FileMode
	Size() int64
	Owner() (uint32, uint32)
	Lookup(context.Context, string) (Node, error)
	ReadLink(context.Context) (string, error)
	ReadPages(context.Context, []byte, int64) (int, error)
}

type Credentials struct {
	UID, GID uint32
	Groups   []uint32
}

type Access uint8

const (
	Execute Access = 1
	Write   Access = 2
	Read    Access = 4
)

func (c Credentials) allows(n Node, want Access) bool {
	uid, gid := n.Owner()
	bits := n.Mode().Perm()
	switch {
	case c.UID == uid:
		bits >>= 6
	case c.GID == gid || slices.Contains(c.Groups, gid):
		bits >>= 3
	}
	return Access(bits)&want == want
}

// A volume instance scopes inode numbers and cache lifetime. Reuse it
// across views for the same lease, even when mounted at different paths.
type Volume struct {
	root  Node
	pages [256]slot
}

func NewVolume(root Node) (*Volume, error) {
	if root == nil || !root.Mode().IsDir() {
		return nil, ErrNotDir
	}
	return &Volume{root: root}, nil
}

type mount struct {
	volume *Volume
	noExec bool
}
type point struct {
	mount *mount
	inode uint32
}
type entry struct {
	mount  *mount
	node   Node
	parent *entry
}

type View struct {
	root   *entry
	mounts map[point]*mount
}

func (v *Volume) View(noExec bool) *View {
	return &View{&entry{mount: &mount{v, noExec}, node: v.root}, make(map[point]*mount)}
}

// Attach returns a new administrative view. Existing walks retain their
// original topology. Stacking mounts at an existing mount root is forbidden.
func (v *View) Attach(ctx context.Context, c Credentials, path string, vol *Volume, noExec bool) (*View, error) {
	if vol == nil || vol.root == nil || !strings.HasPrefix(path, "/") {
		return nil, fs.ErrInvalid
	}
	e, err := v.resolve(ctx, c, nil, path, Resolve{NoSymlinks: true})
	if err != nil {
		return nil, err
	}
	if !e.node.Mode().IsDir() {
		return nil, ErrNotDir
	}
	if e.parent == nil || e.mount != e.parent.mount {
		return nil, fs.ErrExist
	}
	m := maps.Clone(v.mounts)
	m[point{e.mount, e.node.Inode()}] = &mount{vol, noExec}
	return &View{v.root, m}, nil
}

// Directory is bound to its originating view. A nil starting directory
// selects that view's root.
type Directory struct {
	view  *View
	entry *entry
}

func (v *View) Directory(ctx context.Context, c Credentials, base *Directory, path string) (*Directory, error) {
	e, err := v.resolve(ctx, c, base, path, Resolve{})
	if err != nil {
		return nil, err
	}
	if !e.node.Mode().IsDir() {
		return nil, ErrNotDir
	}
	if !c.allows(e.node, Execute) {
		return nil, fs.ErrPermission
	}
	return &Directory{v, e}, nil
}

func (v *View) Restrict(d *Directory) (*View, error) {
	if d == nil || d.view != v {
		return nil, fs.ErrPermission
	}
	root := *d.entry
	root.parent = nil
	return &View{&root, v.mounts}, nil
}

type Resolve struct {
	NoFollow, NoSymlinks, NoCrossMount bool
}

type Info struct {
	volume   *Volume
	Inode    uint32
	Mode     fs.FileMode
	Size     int64
	UID, GID uint32
}

func (e *entry) info() Info {
	n := e.node
	uid, gid := n.Owner()
	return Info{e.mount.volume, n.Inode(), n.Mode(), n.Size(), uid, gid}
}

func (v *View) Walk(ctx context.Context, c Credentials, base *Directory, path string, opt Resolve) (Info, error) {
	e, err := v.resolve(ctx, c, base, path, opt)
	if err != nil {
		return Info{}, err
	}
	return e.info(), nil
}

func (v *View) resolve(ctx context.Context, c Credentials, base *Directory, path string, opt Resolve) (*entry, error) {
	if len(path) >= 4096 {
		return nil, ErrTooLong
	}
	if path == "" {
		return nil, fs.ErrNotExist
	}
	if strings.IndexByte(path, 0) >= 0 {
		return nil, fs.ErrInvalid
	}
	cur := v.root
	if path[0] != '/' && base != nil {
		if base.view != v {
			return nil, fs.ErrPermission
		}
		cur = base.entry
	}
	links := 0
	for {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		path = strings.TrimLeft(path, "/")
		if path == "" {
			return cur, nil
		}
		if !cur.node.Mode().IsDir() {
			return nil, ErrNotDir
		}
		if !c.allows(cur.node, Execute) {
			return nil, fs.ErrPermission
		}
		name, tail, slash := strings.Cut(path, "/")
		if len(name) > 255 {
			return nil, ErrTooLong
		}
		path = tail
		switch name {
		case ".":
			continue
		case "..":
			if cur.parent != nil {
				if opt.NoCrossMount && cur.mount != cur.parent.mount {
					return nil, fs.ErrPermission
				}
				cur = cur.parent
			}
			continue
		}
		n, err := cur.node.Lookup(ctx, name)
		if err != nil {
			return nil, err
		}
		m := cur.mount
		if child := v.mounts[point{m, n.Inode()}]; child != nil {
			if opt.NoCrossMount {
				return nil, fs.ErrPermission
			}
			m, n = child, child.volume.root
		}
		if n.Mode()&fs.ModeSymlink != 0 && (slash || !opt.NoFollow) {
			links++
			if links > 40 || opt.NoSymlinks {
				return nil, ErrLoop
			}
			target, err := n.ReadLink(ctx)
			if err != nil {
				return nil, err
			}
			if target == "" || strings.IndexByte(target, 0) >= 0 {
				return nil, fs.ErrInvalid
			}
			if len(target) >= 4096 || slash && len(target)+1+len(tail) >= 4096 {
				return nil, ErrTooLong
			}
			if target[0] == '/' {
				if opt.NoCrossMount && cur.mount != v.root.mount {
					return nil, fs.ErrPermission
				}
				cur = v.root
			}
			path = target
			if slash {
				path += "/" + tail
			}
			continue
		}
		if slash && !n.Mode().IsDir() {
			return nil, ErrNotDir
		}
		cur = &entry{m, n, cur}
	}
}
