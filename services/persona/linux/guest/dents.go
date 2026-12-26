//go:build glendaguest

package guest

// UnixFiles returns one linux_dirent64 and commits its d_off. The single
// resident persona serializes this whole syscall, including dup/fork users
// of the same description. No wait or return to userspace is allowed between
// saving a cookie and restoring it on a failed checked copy.
func (p *page) getdents(fd, buf, count uint64) int64 {
	const minimum, maximum = 24, 280 // aligned header, 1..255 bytes and NUL
	// Linux takes unsigned int arguments even on 64-bit targets.
	fd, count = uint64(uint32(fd)), uint64(uint32(count))
	if count > p[3] {
		count = p[3]
	}
	cookie := int64(-1)
	if count >= minimum {
		cookie = p.files(5, fd, 0, 1, 0) // SEEK_CUR
	}
	if cookie < 0 {
		// Preserve the directory operation's errno, including ENOTDIR on
		// pipes and success for a short buffer at the end of a directory.
		n := p.files(6, fd, count, 0, 0)
		if n > 0 {
			return -5
		}
		return n
	}
	var done uint64
	for entries := 0; entries < 8 && count-done >= minimum; entries++ {
		n := p.files(6, fd, count-done, 0, 0)
		if n <= 0 {
			if done == 0 {
				return n
			}
			break
		}
		if n < minimum || n > maximum || n&7 != 0 || uint64(n) > count-done {
			p.files(5, fd, uint64(cookie), 0, 0)
			return -5
		}
		// Take d_off from the service loan before copyout. Never trust a
		// cookie read back from a user mapping, including shared mappings.
		next := p.word(8)
		if p.copyout(buf+done, 0, uint64(n)) < 0 {
			if p.files(5, fd, uint64(cookie), 0, 0) != cookie {
				return -5
			}
			if done == 0 {
				return -14
			}
			break
		}
		done += uint64(n)
		cookie = int64(next)
		// A later record must fit on the page just written. Do not
		// touch a possibly inaccessible next page after a valid prefix.
		if (buf+done-1)&(elfPage-1) >= elfPage-maximum {
			break
		}
	}
	return int64(done)
}
