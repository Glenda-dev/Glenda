// Independent QEMU harness. The guest sees only stage-2 RAM. The tiny
// EL2 host serializes hardware exits to the actual Go monitor via a private
// mailbox outside that RAM. A PL011 byte is the handoff in either direction.
package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/binary"
	"fmt"
	"io"
	"os"
	"os/exec"
	"runtime"
	"strconv"
	"syscall"
	"time"
	"unsafe"

	"glenda/services/virtualization/chimera/guest"
)

func check(err error) {
	if err != nil {
		panic(err)
	}
}
func ptr(b []byte) uint64 { return uint64(uintptr(unsafe.Pointer(&b[0]))) }
func main() {
	rounds := 2
	if value := os.Getenv("VM1_ROUNDS"); value != "" {
		n, err := strconv.Atoi(value)
		check(err)
		if n < 0 {
			panic("VM1_ROUNDS must be non-negative")
		}
		rounds = n
	}
	if os.Getenv("VM1_REBOOT") == "1" && rounds < 2 {
		panic("VM1_REBOOT needs at least two rounds")
	}
	disk := make([]byte, 16<<20)
	h, err := os.CreateTemp("", "vm1-ram")
	check(err)
	defer os.Remove(h.Name())
	defer h.Close()
	check(h.Truncate(1 << 30))
	mem, err := syscall.Mmap(int(h.Fd()), 0, 1<<30, syscall.PROT_READ|syscall.PROT_WRITE, syscall.MAP_SHARED)
	check(err)
	defer syscall.Munmap(mem)
	ctx, cancel := context.WithTimeout(context.Background(), time.Duration(rounds+1)*20*time.Second)
	defer cancel()
	checkRefusal(h.Name(), mem, "cortex-a72", "VM1 requires VHE and GICv3")
	checkRefusal(h.Name(), mem, "neoverse-n1", "VM1 stage 2 permission fault")
	cmd := emulator(ctx, h.Name(), "neoverse-n1")
	in, err := cmd.StdinPipe()
	check(err)
	out, err := cmd.StdoutPipe()
	check(err)
	cmd.Stderr = os.Stderr
	check(cmd.Start())
	r := bufio.NewReader(out)

	for i := -1; i < rounds; i++ {
		run(i, disk, mem, r, in)
		if i >= 0 {
			fmt.Printf("VM1 cycle %d/%d completed\n", i+1, rounds)
		}
	}
	_, err = in.Write([]byte{0})
	check(err)
	check(cmd.Wait())
}

func emulator(ctx context.Context, name, cpu string) *exec.Cmd {
	return exec.CommandContext(ctx, "qemu-system-aarch64",
		"-M", "virt,virtualization=on,gic-version=3,memory-backend=ram",
		"-object", "memory-backend-file,id=ram,size=1G,share=on,mem-path="+name,
		"-cpu", cpu, "-smp", "1", "-m", "1024", "-nographic", "-nodefaults",
		"-serial", "stdio", "-kernel", os.Args[1])
}

// A one-instruction guest attempts to overwrite its own KHB1 record.
// Cortex-A72 must refuse before entry. A VHE CPU must run the guest and
// return a real stage-2 permission fault without changing the record.
func checkRefusal(name string, mem []byte, cpu, reason string) {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	cmd := emulator(ctx, name, cpu)
	in, err := cmd.StdinPipe()
	check(err)
	out, err := cmd.StdoutPipe()
	check(err)
	cmd.Stderr = os.Stderr
	check(cmd.Start())
	r := bufio.NewReader(out)
	_, err = r.ReadBytes(2)
	check(err)
	args := []uint64{0x40000000, 0x5fc00000, 416, 4096, 1, 1, 4}
	for i, v := range args {
		binary.LittleEndian.PutUint64(mem[0x4004080+8*i:], v)
	}
	binary.LittleEndian.PutUint32(mem[0x30000000:], 0xf9000000) // str x0, [x0]
	page := mem[0x2fc00000:0x2fc01000]
	copy(page, "KHB1")
	snapshot := bytes.Clone(page)
	_, err = in.Write([]byte{1})
	check(err)
	for {
		c, err := r.ReadByte()
		check(err)
		if c != 1 {
			check(r.UnreadByte())
			break
		}
		// Poll before first entry. It cannot produce a guest-side effect.
		if binary.LittleEndian.Uint64(mem[0x4004000:]) != 3 {
			panic("unexpected monitor effect")
		}
		clear(mem[0x4004000:0x4004080])
		_, err = in.Write([]byte{1})
		check(err)
	}
	result, err := io.ReadAll(r)
	check(err)
	check(cmd.Wait())
	if !bytes.Contains(result, []byte(reason)) || !bytes.Equal(snapshot, page) {
		panic(fmt.Sprintf("unexpected %s result %s", cpu, result))
	}
	fmt.Printf("refused on %s: %s\n", cpu, reason)
}

func run(round int, disk, mem []byte, r *bufio.Reader, in io.Writer) {
	if round < 0 {
		for {
			c, err := r.ReadByte()
			check(err)
			if c == 2 {
				break
			}
			fmt.Printf("%c", c)
		}
	}
	// The EL2 host waits outside the guest until the image and arguments
	// have been published. The previous RAM backing is no longer accessible.
	clear(mem[0x10000000:0x30000000])
	imagePath := os.Args[2]
	if round < 0 {
		imagePath = os.Args[4] + "/xnu.bin"
	}
	image, err := os.ReadFile(imagePath)
	check(err)
	initrd := []byte{0}
	if round >= 0 {
		initrd, err = os.ReadFile(os.Args[3])
		check(err)
	}
	var reply []byte
	var host bytes.Buffer
	flushed, sent, received := false, false, false
	input := []byte("hello-vm1\n")
	reboot := round == 0 && os.Getenv("VM1_REBOOT") == "1"
	if reboot {
		input = []byte("reset\n")
	}
	var output bytes.Buffer
	guest.HostGate = func(_, _, op, a, b, c, d uint64) uint64 {
		buf := guest.HostBuffer(a, b)
		if buf == nil {
			panic("unapproved staging range")
		}
		switch op {
		case 1:
			if !bytes.Contains(output.Bytes(), []byte("VM1 console ready")) {
				return 0
			}
			n := copy(buf, input)
			input = input[n:]
			return uint64(n)
		case 2:
			output.Write(buf)
			_, err := os.Stdout.Write(buf)
			check(err)
			return b
		case 3:
			return uint64(copy(buf, disk[c:]))
		case 4:
			return uint64(copy(disk[c:], buf))
		case 5:
			flushed = true
			return 0
		case 6:
			if reply == nil {
				return 0
			}
			if b < 64 {
				panic("undersized receive")
			}
			copy(buf, reply)
			reply = nil
			received = true
			return 64
		case 7:
			if b != 64 || buf[12] != 0x88 || buf[13] != 0xb5 {
				return b
			}
			if !bytes.Equal(buf[:12], []byte{2, 0, 0, 0, 0, 1, 2, 0x47, 0x4c, 0, 0, 1}) || string(buf[14:22]) != "VM1PING!" {
				panic("wrong Ethernet header")
			}
			for i := 22; i < 64; i++ {
				if buf[i] != byte(i^0x5a) {
					panic("wrong Ethernet payload")
				}
			}
			sent = true
			reply = bytes.Clone(buf)
			copy(reply, buf[6:12])
			copy(reply[6:], buf[:6])
			copy(reply[14:], "VM1PONG!")
			return b
		}
		return ^uint64(0)
	}
	req := [16]uint64{0, ptr(mem[0x10000000:]), 0x20000000, ptr(image), uint64(len(image)), ptr(initrd), uint64(len(initrd)), 2, 62500000, 1, uint64(len(disk)), 0}
	var rx uint64
	if round < 0 {
		text, err := os.ReadFile(os.Args[4] + "/xnu.rx")
		check(err)
		rx = binary.LittleEndian.Uint64(text)
		req[0], req[5], req[6], req[7] = 5, rx, 1, 1
	}
	guest.Dispatch(req[:])
	runtime.KeepAlive(image)
	runtime.KeepAlive(initrd)
	if req[0] != 0 {
		panic("image admission failed")
	}
	// QEMU must observe instruction-page updates via its emulated CPU.
	// Mutating the backing file alone bypasses TCG translation invalidation.
	if len(image) > 0x08000000 {
		panic("image exceeds staging grant")
	}
	copy(mem[0x30000000:], image)
	params := []uint64{req[1], req[2], 0, rx, 2, uint64(100 + round), uint64(len(image))}
	if round < 0 {
		params[2], params[4] = req[3], 1
	}
	for i, v := range params {
		binary.LittleEndian.PutUint64(mem[0x4004080+8*i:], v)
	}

	_, err = in.Write([]byte{1})
	check(err)
	m := mem[0x4004000:]
	for {
		c, err := r.ReadByte()
		check(err)
		if c == 2 {
			break
		}
		if c != 1 {
			host.WriteByte(c)
			fmt.Printf("%c", c)
			continue
		}
		for i := range req {
			req[i] = binary.LittleEndian.Uint64(m[8*i:])
		}
		old := req
		guest.Dispatch(req[:])
		if req[0] != 0 {
			panic(fmt.Sprintf("rejected dispatch %x", old))
		}
		for i, x := range req {
			binary.LittleEndian.PutUint64(m[8*i:], x)
		}
		_, err = in.Write([]byte{1})
		check(err)
	}
	if round < 0 {
		marker := "KHI fixture: two tasks Yield Leave"
		if os.Getenv("GLENDA_XNU") != "" {
			marker = "XNU Mach: DualQ drained"
		}
		if !bytes.Contains(host.Bytes(), []byte("result Shutdown")) || !bytes.Contains(output.Bytes(), []byte(marker)) {
			panic("KHI fixture incomplete")
		}
		return
	}
	terminal, echo, action := "result Shutdown", "VM1 echo hello-vm1", "VM1 poweroff"
	if reboot {
		terminal, echo, action = "result Reset", "VM1 echo reset", "VM1 reboot"
	}
	if round == 0 && !bytes.Contains(host.Bytes(), []byte("VM1 100ms pause resumed, charge unchanged")) {
		panic("missing pause")
	}
	if !bytes.Contains(host.Bytes(), []byte(terminal)) || !flushed || !sent || !received {
		panic("VM1 missing host completion")
	}
	for _, marker := range []string{"VM1 Linux /init", "VM1 SMP migrated 0-1-0", "VM1 block flush ok", "VM1 net peer ok", "VM1 hotplug off-on ok", echo, action} {
		if !bytes.Contains(output.Bytes(), []byte(marker)) {
			panic("VM1 missing " + marker)
		}
	}
	if round > 0 && !bytes.Contains(output.Bytes(), []byte("VM1 block persisted")) {
		panic("VM1 failed disk persistence")
	}
}
