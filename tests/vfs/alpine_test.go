package vfs_test

import (
	"context"
	"errors"
	"glenda/services/fs/ext4"
	"glenda/services/fs/vfs"
	"glenda/services/persona/linux"
	"glenda/tests/internal/fixture"
	"io/fs"
	"os"
	"testing"
)

// Only this host harness composes implementations directly.
type node struct {
	ext4.Node
	volume *ext4.Volume
}

func (n node) Lookup(ctx context.Context, name string) (vfs.Node, error) {
	child, err := n.volume.Lookup(ctx, n.Node, name)
	return node{child, n.volume}, err
}
func (n node) ReadLink(ctx context.Context) (string, error) { return n.volume.ReadLink(ctx, n.Node) }
func (n node) ReadPages(ctx context.Context, p []byte, off int64) (int, error) {
	return n.volume.ReadPages(ctx, n.Node, p, off)
}

func check(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func TestAlpine(t *testing.T) {
	for _, arch := range fixture.Arches(t) {
		machine := linux.Machine(fixture.Machine(arch))
		t.Run(arch, func(t *testing.T) {
			ctx := t.Context()
			disk, err := os.Open("../../target/alpine/" + arch + "/base.ext4")
			if errors.Is(err, fs.ErrNotExist) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				t.Skip("prepare Alpine image first")
			}
			check(t, err)
			defer disk.Close()
			st, err := disk.Stat()
			check(t, err)
			vol, err := ext4.Mount(ctx, disk, st.Size())
			check(t, err)
			root, err := vol.Root(ctx)
			check(t, err)
			mounted, err := vfs.NewVolume(node{root, vol})
			check(t, err)
			view := mounted.View(false)
			cred := vfs.Credentials{UID: 1000, GID: 1000}
			read := func(name string) ([]byte, vfs.Info) {
				t.Helper()
				f, err := view.Open(ctx, cred, nil, name, vfs.Read|vfs.Execute, vfs.Resolve{})
				if err != nil {
					t.Fatalf("%s: %v", name, err)
				}
				defer f.Close()
				info, err := f.Stat()
				check(t, err)
				if info.Size <= 0 || info.Size > 16<<20 {
					t.Fatal(info.Size)
				}
				data := make([]byte, info.Size)
				n, err := f.ReadAt(ctx, data, 0)
				check(t, err)
				if n != len(data) {
					t.Fatal(n)
				}
				return data, info
			}
			link, err := view.Walk(ctx, cred, nil, "/bin/sh", vfs.Resolve{NoFollow: true})
			check(t, err)
			if link.Mode&fs.ModeSymlink == 0 {
				t.Fatal(link.Mode)
			}
			ld := "/lib/ld-musl-" + arch + ".so.1"
			_, busy := read("/bin/busybox")
			for _, name := range []string{"/bin/sh", "/sbin/init", "/bin/busybox", ld, "/sbin/apk"} {
				program, info := read(name)
				if (name == "/bin/sh" || name == "/sbin/init") && info != busy {
					t.Fatal(name)
				}
				l := linux.Launch{Machine: machine, MainBase: 0x40000000, InterpreterBase: 0x2000000000, StackTop: 0x3000000000, ExecName: name, Args: []string{name}, Env: []string{"PATH=/bin:/sbin"}, UID: cred.UID, EUID: cred.UID, GID: cred.GID, EGID: cred.GID, Random: [16]byte{42}}
				interp, err := linux.Interpreter(program, machine, l.MainBase)
				check(t, err)
				var loader []byte
				if name != ld {
					if interp != ld {
						t.Fatal(interp)
					}
					loader, _ = read(interp)
				} else if interp != "" {
					t.Fatal(interp)
				}
				plan, err := linux.Prepare(l, program, interp, loader)
				check(t, err)
				entry := plan.Program.Entry
				if interp != "" {
					entry = plan.Loader.Entry
				}
				if plan.PC == 0 || plan.PC != entry || plan.SP%16 != 0 || plan.SP < plan.Stack.Address || plan.SP >= plan.Stack.Address+uint64(len(plan.Stack.Data)) || len(plan.Stack.Data) == 0 {
					t.Fatal(name, plan.PC, plan.SP, plan.Stack.Address)
				}
				t.Logf("%s inode=%d pc=%#x sp=%#x", name, info.Inode, plan.PC, plan.SP)
			}
		})
	}
}
