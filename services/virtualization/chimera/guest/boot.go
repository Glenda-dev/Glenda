// Package guest implements the allocation-free VM1 machine model. The
// monitor serializes callbacks and pins the instance and its buffers until
// all virtual CPUs and device jobs have drained.
package guest

import "unsafe"

const (
	ramBase  = 0x40000000
	ramBytes = 0x20000000
	dtbBase  = 0x48000000
	initBase = 0x50000000
)

func address(v uint64) unsafe.Pointer   { return *(*unsafe.Pointer)(unsafe.Pointer(&v)) }
func data(base, size uint64) []byte     { return unsafe.Slice((*byte)(address(base)), size) }
func validRange(base, size uint64) bool { return base != 0 && size != 0 && base <= ^uint64(0)-size }
func intersects(a, n, b, m uint64) bool { return a < b+m && b < a+n }

func le16(p []byte) uint16 { return uint16(p[0]) | uint16(p[1])<<8 }
func le32(p []byte) uint32 { return uint32(le16(p)) | uint32(le16(p[2:]))<<16 }
func le64(p []byte) uint64 { return uint64(le32(p)) | uint64(le32(p[4:]))<<32 }
func store32(p []byte, v uint32) {
	p[0], p[1], p[2], p[3] = byte(v), byte(v>>8), byte(v>>16), byte(v>>24)
}

// The launcher has already reserved disjoint, coherent, page-aligned RAM.
// It performs cache maintenance and instruction synchronization before EL1.
func boot(p []uint64) bool {
	ram, n, image, file, initrd, length, cpus := p[1], p[2], p[3], p[4], p[5], p[6], p[7]
	if n != ramBytes || ram%4096 != 0 || !validRange(ram, n) || file < 64 || file > dtbBase-ramBase ||
		length < 110 || length > ramBytes+ramBase-initBase || !validRange(image, file) || !validRange(initrd, length) ||
		intersects(ram, n, image, file) || intersects(ram, n, initrd, length) || intersects(image, file, initrd, length) ||
		cpus < 1 || cpus > 8 || p[8] == 0 || p[9] == 0 || p[10]%512 != 0 || p[11] > 1 {
		return false
	}
	img := data(image, file)
	off, size, flags := le64(img[8:]), le64(img[16:]), le64(img[24:])
	if le32(img[56:]) != 0x644d5241 || off&3 != 0 || off > dtbBase-ramBase || size < file || size > dtbBase-ramBase-off || flags&^8 != 2 {
		return false
	}
	archive := data(initrd, length)
	if le32(archive) != 0x37303730 || le16(archive[4:]) != 0x3130 {
		return false
	}
	mem := data(ram, n)
	tree := mem[dtbBase-ramBase : dtbBase-ramBase+8192]
	dtbSize := buildTree(tree, uint32(cpus), uint32(length))
	copy(mem[off:off+size], img)
	clear(mem[off+file : off+size])
	copy(mem[initBase-ramBase:], archive)
	machine = vm{ram: ram, cpus: cpus, gate: p[9], capacity: p[10], readonly: p[11] != 0}
	p[1], p[2], p[3] = ramBase+off, dtbBase, uint64(dtbSize)
	return true
}

// FDT structure and strings each occupy at most 4 KiB for all eight CPUs.
// Separate cursors allow property names to be appended without allocation.
type treeWriter struct {
	buf        []byte
	pos, names int
}

func (w *treeWriter) word(v uint32) {
	b := w.buf[w.pos:]
	b[0], b[1], b[2], b[3] = byte(v>>24), byte(v>>16), byte(v>>8), byte(v)
	w.pos += 4
}
func (w *treeWriter) text(s string) {
	copy(w.buf[w.pos:], s)
	w.pos = (w.pos + len(s) + 4) &^ 3
}
func (w *treeWriter) begin(name string) { w.word(1); w.text(name) }
func (w *treeWriter) end()              { w.word(2) }
func (w *treeWriter) property(key string, n int) {
	w.word(3)
	w.word(uint32(n))
	w.word(uint32(w.names))
	copy(w.buf[4096+w.names:], key)
	w.names += len(key) + 1
}
func (w *treeWriter) str(key, val string)       { w.property(key, len(val)+1); w.text(val) }
func (w *treeWriter) cell(key string, v uint32) { w.property(key, 4); w.word(v) }
func (w *treeWriter) addr(key string, v uint32) { w.property(key, 8); w.word(0); w.word(v) }
func (w *treeWriter) area(base, size uint32)    { w.word(0); w.word(base); w.word(0); w.word(size) }
func (w *treeWriter) irq(kind, id uint32)       { w.word(kind); w.word(id); w.word(4) }

func buildTree(buf []byte, cpus, length uint32) int {
	clear(buf)
	w := treeWriter{buf: buf, pos: 56}
	w.begin("")
	w.str("compatible", "glenda,vm1")
	w.cell("#address-cells", 2)
	w.cell("#size-cells", 2)
	w.cell("interrupt-parent", 1)
	w.begin("memory@40000000")
	w.str("device_type", "memory")
	w.property("reg", 16)
	w.area(ramBase, ramBytes)
	w.end()
	w.begin("chosen")
	w.str("bootargs", "console=hvc0 rdinit=/init")
	w.addr("linux,initrd-start", initBase)
	w.addr("linux,initrd-end", initBase+length)
	w.end()
	w.begin("cpus")
	w.cell("#address-cells", 1)
	w.cell("#size-cells", 0)
	for i := uint32(0); i < cpus; i++ {
		w.begin("cpu@0")
		w.buf[w.pos-4] = byte('0' + i)
		w.str("device_type", "cpu")
		w.str("compatible", "arm,arm-v8")
		w.cell("reg", i)
		w.str("enable-method", "psci")
		w.end()
	}
	w.end()
	w.begin("psci")
	w.str("compatible", "arm,psci-1.0\x00arm,psci-0.2")
	w.str("method", "hvc")
	w.end()
	w.begin("interrupt-controller@8000000")
	w.cell("phandle", 1)
	w.str("compatible", "arm,gic-v3")
	w.property("interrupt-controller", 0)
	w.cell("#interrupt-cells", 3)
	w.cell("#address-cells", 0)
	w.property("reg", 32)
	w.area(0x08000000, 0x10000)
	w.area(0x080a0000, cpus*0x20000)
	w.addr("redistributor-stride", 0x20000)
	w.end()
	w.begin("timer")
	w.str("compatible", "arm,armv8-timer")
	w.property("interrupts", 48)
	w.irq(1, 13)
	w.irq(1, 14)
	w.irq(1, 11)
	w.irq(1, 10)
	w.end()
	for i := uint32(0); i < 3; i++ {
		if i == 0 {
			w.begin("virtio_mmio@a000000")
		} else if i == 1 {
			w.begin("virtio_mmio@a010000")
		} else {
			w.begin("virtio_mmio@a020000")
		}
		w.str("compatible", "virtio,mmio")
		w.property("reg", 16)
		w.area(0x0a000000+i*0x10000, 0x1000)
		w.property("interrupts", 12)
		w.irq(0, 16+i)
		w.property("dma-coherent", 0)
		w.end()
	}
	w.end()
	w.word(9)
	strings := w.pos
	copy(buf[strings:], buf[4096:4096+w.names])
	total := strings + w.names
	w.pos = 0
	w.word(0xd00dfeed)
	w.word(uint32(total))
	w.word(56)
	w.word(uint32(strings))
	w.word(40)
	w.word(17)
	w.word(16)
	w.word(0)
	w.word(uint32(w.names))
	w.word(uint32(strings - 56))
	clear(buf[total:])
	return total
}
