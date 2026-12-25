//go:build glendaguest

package guest

func (p *page) x86Stat(ino, mode, size, uid, gid, links, blocks, dev uint64) {
	p.set(8, ino)
	p.set(16, links)
	p.set(24, mode|uid<<32)
	p.set(32, gid)
	p.set(40, dev)
	p.set(48, size)
	p.set(56, 4096)
	p.set(64, blocks)
	p.set(72, p[15])
	p.set(88, p[16])
	p.set(104, p[17])
}

// The resident service uses the aligned asm-generic epoll_event layout.
// AMD64 packs its data field at byte 4. Compact in increasing order.
func (p *page) x86PackEvents(n uint64) {
	for i := uint64(0); i < n; i++ {
		events, data := p.word(i*16), p.word(i*16+8)
		p.set(i*12, events)
		p.set(i*12+4, data)
	}
}
