package guest

import "unsafe"

func (d volume) header(pos uint64, kind, sequence uint32) {
	d.putBE(pos, magic)
	d.putBE(pos+4, kind)
	d.putBE(pos+8, sequence)
}

// Stage the entire transaction in the resident journal range. Each descriptor
// starts with an explicit UUID. The remainder reuse it and the last tag
// terminates the list. Zero the future commit slot before publishing s_start
// so an old commit can never make a partial transaction visible.
func (d volume) stage(count uint64, sequence uint32) uint64 {
	next := uint64(d.js + block)
	home := uint64(0)
	for count != 0 {
		desc := next
		next += block
		d.zeroBlock(desc)
		d.header(desc, descriptor, sequence)
		tag := desc + 12
		for j := uint64(0); j < perDescriptor && count != 0; j++ {
			if home != 0 {
				home = d.nextDirty(home)
			}
			if home == d.blocks {
				return 0
			}
			flags := uint32(0)
			if j != 0 {
				flags = sameUUID
			}
			if j == perDescriptor-1 || count == 1 {
				flags |= lastTag
			}
			d.copyBlock(next, home*block)
			if d.be(next) == magic {
				flags |= escape
				d.putBE(next, 0)
			}
			d.putBE(tag, uint32(home))
			d.putBE(tag+4, flags)
			tag += 8
			if j == 0 {
				for k := uint64(0); k < 16; k++ {
					d.put(tag+k, d.byteAt(d.js+48+k))
				}
				tag += 16
			}
			count--
			home++
			next += block
		}
	}
	d.zeroBlock(next)
	return next
}

func (d volume) sync(count uint64, mounted bool) uint64 {
	sequence := d.be(d.js + 24)
	d.needsRecovery(true)
	end := d.stage(count, sequence)
	if end == 0 {
		return corrupt
	}
	// Block zero contains both the ext4 superblock and the recovery flag.
	// Publish the flag on the old disk image, never on new allocation counts
	// before their matching bitmaps are committed. The desired image is already
	// safe in the first journal data block.
	if r := d.transfer(4, 0, block); r != 0 {
		return r
	}
	if r := d.validate(); r != 0 {
		return r
	}
	// Until s_start is published, the inactive log can reach disk in any
	// order relative to the recovery flag. A previous mounted checkpoint
	// already persisted that flag. Always verify the old superblock first.
	if d.le(super+96)&recoverFlag == 0 {
		d.needsRecovery(true)
		if r := d.transfer(5, 0, block); r != 0 {
			return r
		}
	}
	if r := d.persist(d.js+block, end-d.js); r != 0 {
		return r
	}
	d.putBE(d.js+28, 1)
	if r := d.persist(d.js, block); r != 0 {
		return r
	}
	d.header(end, commit, sequence)
	if r := d.persist(end, block); r != 0 {
		return r
	}
	d.committed(sequence, count)
	d.copyBlock(0, d.js+2*block)
	if d.be(d.js+block+16)&escape != 0 {
		d.putBE(0, magic)
	}
	if r := d.checkpoint(count); r != 0 {
		return r
	}
	return d.finish(sequence, mounted)
}

// Checkpoint coalesces consecutive home blocks. Replaying these writes any
// number of times is safe while the committed journal remains published.
// remaining includes block zero. sync independently counted the bitmap;
// replay checked the tag count against a second scan before getting here.
func (d volume) checkpoint(remaining uint64) uint64 {
	for j := uint64(0); remaining != 0; {
		if j != 0 {
			j = d.nextDirty(j)
			if j == d.blocks {
				return corrupt
			}
		}
		first := j
		j++
		for j < d.blocks && d.dirty(j) {
			j++
		}
		if j-first > remaining {
			return corrupt
		}
		remaining -= j - first
		if r := d.transfer(5, first*block, (j-first)*block); r != 0 {
			return r
		}
	}
	return d.flush()
}

func (d volume) finish(sequence uint32, mounted bool) uint64 {
	d.putBE(d.js+24, sequence+1)
	d.putBE(d.js+28, 0)
	if r := d.persist(d.js, block); r != 0 {
		return r
	}
	d.needsRecovery(false)
	// s_start == 0 is already durable. A crash before clean unmount
	// takes replay's empty-log path and cannot replay the old transaction.
	if mounted {
		return 0
	}
	return d.persist(0, block)
}

// scan accepts only the single ordered transaction emitted by stage. Verify
// all tags before modifying home blocks. A zero commit slot means that the
// write never committed. An unexpected journal layout is never discarded.
func (d volume) scan(sequence uint32, apply bool) uint64 {
	limit := d.js + logBlocks*block
	pos := uint64(d.js + block)
	total := uint64(0)
	prior := uint64(0)
	for pos < limit {
		if d.be(pos) == 0 && total != 0 {
			if d.be(pos+4) != 0 || d.be(pos+8) != 0 {
				return corrupt
			}
			return 0
		}
		if d.be(pos) != magic || d.be(pos+8) != sequence {
			return corrupt
		}
		if d.be(pos+4) == commit && total != 0 {
			return total
		}
		if d.be(pos+4) != descriptor {
			return corrupt
		}
		tag := pos + 12
		pos += block
		for j := uint64(0); ; j++ {
			if j >= perDescriptor || pos >= limit || total >= maxDirty {
				return corrupt
			}
			home := uint64(d.be(tag))
			flags := d.be(tag + 4)
			tag += 8
			if home >= d.blocks || home >= d.journal && home < d.journal+logBlocks ||
				total == 0 && home != 0 || total != 0 && home <= prior ||
				flags&^(escape|sameUUID|lastTag) != 0 || (flags&sameUUID == 0) != (j == 0) {
				return corrupt
			}
			if j == 0 {
				for k := uint64(0); k < 16; k++ {
					if d.byteAt(tag+k) != d.byteAt(d.js+48+k) {
						return corrupt
					}
				}
				tag += 16
			}
			if flags&escape != 0 && d.be(pos) != 0 {
				return corrupt
			}
			if apply {
				d.copyBlock(home*block, pos)
				if flags&escape != 0 {
					d.putBE(home*block, magic)
				}
				*(*byte)(unsafe.Add(d.marks, home/8)) |= 1 << (home & 7)
			}
			prior = home
			total++
			pos += block
			if flags&lastTag != 0 {
				break
			}
		}
	}
	return corrupt
}

func (d volume) replay() uint64 {
	start := d.be(d.js + 28)
	if d.le(super+96)&recoverFlag == 0 {
		if start != 0 {
			return corrupt
		}
		return 0
	}
	if start == 0 {
		d.needsRecovery(false)
		return d.persist(0, block)
	}
	if start != 1 {
		return unsupported
	}
	sequence := d.be(d.js + 24)
	count := d.scan(sequence, false)
	if int64(count) < 0 {
		return count
	}
	if count != 0 {
		d.clearMarks()
		if d.scan(sequence, true) != count || d.validate() != 0 || d.le(super+96)&recoverFlag == 0 {
			return corrupt
		}
		if r := d.checkpoint(count); r != 0 {
			return r
		}
	}
	return d.finish(sequence, false)
}
