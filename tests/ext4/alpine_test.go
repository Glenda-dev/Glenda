package ext4_test

import (
	"context"
	"crypto/sha256"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"glenda/services/fs/ext4"
	"glenda/tests/internal/fixture"
)

func check(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func lookup(t *testing.T, v *ext4.Volume, p string) ext4.Node {
	t.Helper()
	ctx := t.Context()
	n, err := v.Root(ctx)
	check(t, err)
	for _, name := range strings.Split(p, "/") {
		n, err = v.Lookup(ctx, n, name)
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
	}
	return n
}

func TestAlpine(t *testing.T) {
	for _, arch := range fixture.Arches(t) {
		machine := fixture.Machine(arch)
		t.Run(arch, func(t *testing.T) {
			dir := filepath.Join("../../target/alpine", arch)
			data, err := os.ReadFile(filepath.Join(dir, "manifest.json"))
			if errors.Is(err, os.ErrNotExist) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				t.Skip("prepare Alpine image first")
			}
			check(t, err)
			var m struct {
				Digest          string `json:"base_sha256"`
				Version, Volume string
			}
			check(t, json.Unmarshal(data, &m))
			source, err := os.Open(filepath.Join(dir, "base.ext4"))
			check(t, err)
			defer source.Close()
			dst, err := os.CreateTemp(dir, "ext4-test-*")
			check(t, err)
			defer os.Remove(dst.Name())
			defer dst.Close()
			hash := sha256.New()
			size, err := io.Copy(io.MultiWriter(dst, hash), source)
			check(t, err)
			if fmt.Sprintf("%x", hash.Sum(nil)) != m.Digest {
				t.Fatal("baseline digest mismatch")
			}
			ctx := t.Context()
			v, err := ext4.MountWritable(ctx, dst, size)
			check(t, err)
			id := v.UUID()
			if fmt.Sprintf("%x-%x-%x-%x-%x", id[:4], id[4:6], id[6:8], id[8:10], id[10:]) != m.Volume {
				t.Fatal("volume mismatch")
			}
			root, err := v.Root(ctx)
			check(t, err)
			names, err := v.ReadDir(ctx, root)
			check(t, err)
			if root.Inode() != 2 || !slices.Contains(names, "etc") {
				t.Fatal(names)
			}
			target, err := v.ReadLink(ctx, lookup(t, v, "bin/sh"))
			check(t, err)
			if target != "/bin/busybox" {
				t.Fatal(target)
			}
			for _, p := range []string{"bin/busybox", "lib/ld-musl-" + arch + ".so.1", "sbin/apk"} {
				node := lookup(t, v, p)
				uid, gid := node.Owner()
				if uid != 0 || gid != 0 || node.Mode().Perm() != 0755 {
					t.Fatalf("%s %v %d %d", p, node.Mode(), uid, gid)
				}
				b := make([]byte, 20)
				_, err = v.ReadPages(ctx, node, b, 0)
				check(t, err)
				if string(b[:4]) != "\x7fELF" || binary.LittleEndian.Uint16(b[18:]) != machine {
					t.Fatal(p)
				}
			}
			release := lookup(t, v, "etc/alpine-release")
			_, err = v.Xattrs(ctx, release)
			check(t, err)
			if count, err := v.ReadPages(ctx, release, make([]byte, 4), release.Size()-1); count != 1 || err != io.EOF {
				t.Fatalf("short read %d %v", count, err)
			}
			b := make([]byte, release.Size())
			_, err = v.ReadPages(ctx, release, b, 0)
			check(t, err)
			if string(b) != m.Version+"\n" {
				t.Fatal(string(b))
			}
			if _, err = v.WritePages(ctx, release, b, 1); !errors.Is(err, errors.ErrUnsupported) {
				t.Fatal(err)
			}
			canceled, cancel := context.WithCancel(ctx)
			cancel()
			if _, err = v.WritePages(canceled, release, b, 0); !errors.Is(err, context.Canceled) {
				t.Fatal(err)
			}
			count, err := v.WritePages(ctx, release, []byte("XX"), 1)
			check(t, err)
			if count != 2 {
				t.Fatal(count)
			}
			check(t, v.Commit(ctx))
			check(t, dst.Close())
			reopened, err := os.Open(dst.Name())
			check(t, err)
			defer reopened.Close()
			ro, err := ext4.Mount(ctx, reopened, size)
			check(t, err)
			node := lookup(t, ro, "etc/alpine-release")
			if node.Inode() != release.Inode() {
				t.Fatal("inode changed")
			}
			if _, err = ro.WritePages(ctx, node, b, 0); !errors.Is(err, ext4.ErrReadOnly) {
				t.Fatal(err)
			}
			_, err = ro.ReadPages(ctx, node, b, 0)
			check(t, err)
			if string(b) != m.Version[:1]+"XX"+m.Version[3:]+"\n" {
				t.Fatal(string(b))
			}
			out, err := exec.CommandContext(ctx, "e2fsck", "-fn", dst.Name()).CombinedOutput()
			t.Log(string(out))
			check(t, err)
		})
	}
}
