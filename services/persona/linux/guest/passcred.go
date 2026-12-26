//go:build glendaguest

package guest

// Linux writes SCM_CREDENTIALS before SCM_RIGHTS. Both use eight-byte
// alignment, but cmsg_len excludes padding and can be truncated.
func (p *page) credentialControl(c socketControl, right uint64, flags *uint64) uint64 {
	if c.addr == 0 || c.size < 16 {
		*flags |= 8
		return 0
	}
	length := uint64(28)
	if c.size < length {
		length = c.size
		*flags |= 8
	}
	p.set(0, length)
	p.set(8, 1|2<<32)
	p.set(16, c.pid|c.ids<<32)
	p.set(24, c.ids>>32)
	used := uint64(32)
	if right == 129 {
		*flags |= 8
	} else if right != 0 {
		// receiveRight only installs a descriptor if it fits after credentials.
		p.set(32, 20)
		p.set(40, 1|1<<32)
		p.set(48, right-1)
		used = 56
	}
	if used > c.size {
		used = c.size
	}
	return used
}
