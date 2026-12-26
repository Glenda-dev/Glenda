package persona_test

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"debug/elf"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
	"testing"

	"glenda/services/persona/linux"
	"glenda/tests/internal/fixture"
)

func archive(t *testing.T, arch, digest string) map[string][]byte {
	t.Helper()
	data, err := os.ReadFile("../../target/alpine/" + arch + "/source/alpine-minirootfs-3.25.1-" + arch + ".tar.gz")
	if errors.Is(err, os.ErrNotExist) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
		t.Skip("missing signed Alpine input")
	}
	if err != nil {
		t.Fatal(err)
	}
	if fmt.Sprintf("%x", sha256.Sum256(data)) != digest {
		t.Fatal("unexpected archive digest")
	}
	gz, err := gzip.NewReader(bytes.NewReader(data))
	if err != nil {
		t.Fatal(err)
	}
	defer gz.Close()
	tr := tar.NewReader(gz)
	files := map[string][]byte{}
	for {
		h, err := tr.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			t.Fatal(err)
		}
		name := strings.TrimPrefix(h.Name, ".")
		switch name {
		case "/bin/sh", "/sbin/init":
			if h.Typeflag != tar.TypeSymlink || h.Linkname != "/bin/busybox" {
				t.Fatal(name)
			}
			files[name] = []byte(h.Linkname)
		case "/bin/busybox", "/sbin/apk", "/lib/ld-musl-" + arch + ".so.1":
			if h.Typeflag != tar.TypeReg || h.Mode&0111 == 0 {
				t.Fatal(name)
			}
			files[name], err = io.ReadAll(tr)
			if err != nil {
				t.Fatal(err)
			}
		}
	}
	for _, name := range []string{"/bin/sh", "/sbin/init"} {
		if len(files[name]) == 0 {
			t.Fatal(name)
		}
		files[name] = files[string(files[name])]
	}
	return files
}

func TestAlpine(t *testing.T) {
	digests := map[string]string{
		"loongarch64": "b4f082b6427563d40c51a951f3125371d3d1d6b89468e88009061bcb5500a3ac",
		"riscv64":     "a063c755016f21902d3fee36674737e9dffd2008b610eeefe59221512c93cd72",
		"aarch64":     "ec3045bc27d4fdb0a6f4405f7f8a71058477832225c03f853f062e949d442964",
		"x86_64":      "b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53",
	}
	for _, arch := range fixture.Arches(t) {
		t.Run(arch, func(t *testing.T) {
			files := archive(t, arch, digests[arch])
			ld := "/lib/ld-musl-" + arch + ".so.1"
			l := linux.Launch{Machine: linux.Machine(fixture.Machine(arch)), MainBase: 0x40000000, InterpreterBase: 0x2000000000, StackTop: 0x3000000000, Env: []string{"HOME=/", "PATH=/bin"}, Random: [16]byte{11, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15}, UID: 42, EUID: 43, GID: 44, EGID: 45, Secure: true, HWCap: 1, HWCap2: 2}
			for _, name := range []string{"/bin/sh", "/sbin/init", "/bin/busybox", "/sbin/apk", ld} {
				l.ExecName = name
				l.Args = []string{name, "-i"}
				interp, err := linux.Interpreter(files[name], l.Machine, l.MainBase)
				if err != nil || (name != ld && interp != ld) || (name == ld && interp != "") {
					t.Fatalf("%s interpreter %q %v", name, interp, err)
				}
				p, err := linux.Prepare(l, files[name], interp, files[interp])
				if err != nil {
					t.Fatalf("%s %v", name, err)
				}
				checkImage(t, p.Program, files[name])
				if name != ld {
					checkImage(t, p.Loader, files[ld])
					if p.PC != p.Loader.Entry || p.Loader.Base != l.InterpreterBase {
						t.Fatal("loader PC")
					}
				} else if p.PC != p.Program.Entry {
					t.Fatal("direct entry")
				}
				checkStack(t, l, p)
				t.Logf("%s interpreter=%q pc=%#x sp=%#x AT_ENTRY=%#x AT_PHDR=%#x", name, interp, p.PC, p.SP, p.Program.Entry, p.Program.PHDR)
			}
			app := files["/bin/sh"]
			for _, bad := range [][]byte{nil, app[:63], app[:500], app} {
				if _, err := linux.Prepare(l, app, ld, bad); !errors.Is(err, linux.ErrInterpreter) {
					t.Fatal(err)
				}
			}
			for _, offset := range []int{0, 4, 5, 6, 18, 20, 24, 32, 52, 54, 56, bytes.Index(app, []byte(ld)) + len(ld)} {
				bad := bytes.Clone(app)
				// x86 allows unaligned entry points. Corrupt the high byte
				// of e_entry there to force it outside the mapped image.
				if offset == 24 && l.Machine == linux.AMD64 {
					bad[31] ^= 1
				} else {
					bad[offset] ^= 1
				}
				if _, err := linux.Prepare(l, bad, ld, files[ld]); err == nil {
					t.Fatalf("accepted mutation at %d", offset)
				}
			}
			l.InterpreterBase = l.MainBase
			if _, err := linux.Prepare(l, app, ld, files[ld]); !errors.Is(err, linux.ErrLayout) {
				t.Fatal(err)
			}
		})
	}
}

func checkImage(t *testing.T, im linux.Image, data []byte) {
	t.Helper()
	f, err := elf.NewFile(bytes.NewReader(data))
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	if im.Entry != im.Base+f.Entry || im.PHNum != uint64(len(f.Progs)) {
		t.Fatal("entry or header count")
	}
	i := 0
	for _, h := range f.Progs {
		if h.Type != elf.PT_LOAD {
			continue
		}
		m := im.Loads[i]
		i++
		offset := h.Vaddr % linux.Page
		if m.Address+offset != im.Base+h.Vaddr || uint32(m.Flags) != uint32(h.Flags) || len(m.Data)%linux.Page != 0 || uint64(len(m.Data)) < offset+h.Memsz {
			t.Fatal("mapping")
		}
		if !bytes.Equal(m.Data[offset:offset+h.Filesz], data[h.Off:h.Off+h.Filesz]) || !bytes.Equal(m.Data[offset+h.Filesz:offset+h.Memsz], make([]byte, h.Memsz-h.Filesz)) {
			t.Fatal("load or bss")
		}
		if h.Off == 0 && im.PHDR != m.Address+64 {
			t.Fatal("PHDR")
		}
	}
	if i != len(im.Loads) {
		t.Fatal("extra load")
	}
}

func checkStack(t *testing.T, l linux.Launch, p *linux.Plan) {
	t.Helper()
	if p.SP%16 != 0 || p.Stack.Flags != linux.Read|linux.Write {
		t.Fatal("stack alignment or permissions")
	}
	at := func(addr uint64) []byte { return p.Stack.Data[addr-p.Stack.Address:] }
	pos := p.SP
	pop := func() uint64 { v := binary.LittleEndian.Uint64(at(pos)); pos += 8; return v }
	if pop() != uint64(len(l.Args)) {
		t.Fatal("argc")
	}
	var end uint64
	for _, group := range [][]string{l.Args, l.Env} {
		for _, s := range group {
			start := pop()
			if end != 0 && start != end {
				t.Fatal("argv/envp not contiguous in ascending order")
			}
			end = start + uint64(len(s)+1)
			if !bytes.HasPrefix(at(start), []byte(s+"\x00")) {
				t.Fatal("startup string")
			}
		}
		if pop() != 0 {
			t.Fatal("missing null")
		}
	}
	aux := map[uint64]uint64{}
	for {
		k, v := pop(), pop()
		if k == 0 {
			if v != 0 {
				t.Fatal("AT_NULL")
			}
			break
		}
		if _, ok := aux[k]; ok {
			t.Fatal("duplicate aux")
		}
		aux[k] = v
	}
	for k, want := range map[uint64]uint64{3: p.Program.PHDR, 4: 56, 5: p.Program.PHNum, 6: 4096, 7: p.Loader.Base, 8: 0, 9: p.Program.Entry, 11: 42, 12: 43, 13: 44, 14: 45, 16: 1, 17: 100, 23: 1, 26: 2, 27: 28, 28: 32} {
		if got, ok := aux[k]; !ok || got != want {
			t.Fatalf("auxv %d got %d want %d", k, got, want)
		}
	}
	if len(aux) != 19 || !bytes.HasPrefix(at(aux[25]), l.Random[:]) || !bytes.HasPrefix(at(aux[31]), []byte(l.ExecName+"\x00")) {
		t.Fatal("auxv pointers")
	}
}
