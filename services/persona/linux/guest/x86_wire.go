//go:build glendaguest

package guest

// The resident service uses the aligned asm-generic epoll_event layout.
// AMD64 packs its data field at byte 4. Compact in increasing order.
func (p *page) x86PackEvents(n uint64) {
	for i := uint64(0); i < n; i++ {
		events, data := p.word(i*16), p.word(i*16+8)
		p.set(i*12, events)
		p.set(i*12+4, data)
	}
}
