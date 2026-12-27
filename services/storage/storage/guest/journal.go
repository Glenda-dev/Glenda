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

func (d volume) prepareLog(c *cursor) uint64 {
	count := c.count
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
	c.sequence, c.end = sequence, end
	return d.transfer(5, d.js+block, end-d.js)
}

const (
	writeLog = iota
	publishLog
	commitLog
	writeHomes
	retireLog
	cleanMount
	finished
)

// The cursor contains no borrowed addresses. Each step writes exactly one
// durability group. Advance again only after its FLUSH has succeeded.
type cursor struct {
	count, end, blocks, table, journal uint64
	homeNext, homeLeft                 uint64
	sequence                           uint32
	phase                              uint8
	mounted, needFlush                 bool
}

func (c *cursor) singlePage() bool {
	return c.phase == publishLog || c.phase == commitLog || c.phase == retireLog
}

// The synchronous and detached paths prepare exactly the same bytes.
func (d volume) preparePage(c *cursor) uint64 {
	switch c.phase {
	case publishLog:
		d.putBE(d.js+28, 1)
	case commitLog:
		d.header(c.end, commit, c.sequence)
		return c.end
	case retireLog:
		d.putBE(d.js+24, c.sequence+1)
		d.putBE(d.js+28, 0)
	}
	return d.js
}

func (d volume) prepareHomes(c *cursor) {
	d.committed(c.sequence, c.count)
	d.copyBlock(0, d.js+2*block)
	if d.be(d.js+block+16)&escape != 0 {
		d.putBE(0, magic)
	}
}

func (d volume) step(c *cursor) uint64 {
	if c.singlePage() {
		offset := d.preparePage(c)
		c.phase++
		return d.transfer(5, offset, block)
	}
	phase := c.phase
	c.phase++
	switch phase {
	case writeLog:
		return d.prepareLog(c)
	case writeHomes:
		d.prepareHomes(c)
		return d.writeHomes(c.count)
	case cleanMount:
		// The empty journal is durable. Keep the on-disk recovery bit
		// set for a live mount, while ext4 sees a clean resident header.
		d.needsRecovery(false)
		if c.mounted {
			return 0
		}
		return d.transfer(5, 0, block)
	}
	return corrupt
}

func (d volume) suspend(c *cursor, r uint64) uint64 {
	if int64(r) > 0 {
		c.blocks, c.table, c.journal = d.blocks, d.table, d.journal
		suspended = *c
		receipt = r
	}
	return r
}

func (d volume) run(c *cursor) uint64 {
	for c.phase != finished {
		if c.needFlush {
			// Resume the completed write before advancing to any home block.
			c.needFlush = false
		} else if c.phase == writeHomes && (d.deferHomes || c.homeNext != 0) {
			// Only a durable commit can enter here. Publish COMMIT and
			// restore block zero once, even on a dependent synchronous join.
			if c.homeNext == 0 {
				d.prepareHomes(c)
				c.homeLeft = c.count
			}
			if r := d.writeRanges(&c.homeNext, &c.homeLeft, d.deferHomes); r != 0 {
				return d.suspend(c, r)
			}
			c.phase++
		} else if c.singlePage() && c.mounted && d.deferCommit && d.deferFlush && !d.paged() {
			// Consume once even if both the write and flush complete inline.
			// A future loan requires another successful flush continuation.
			d.deferCommit = false
			offset := d.preparePage(c)
			c.phase++
			r := call(d.gate, 6, 5, offset, block, commitMode, uint64(c.phase))
			if r != 0 {
				c.needFlush = true
				return d.suspend(c, r)
			}
		} else if r := d.step(c); r != 0 {
			return r
		}
		if c.phase == finished && c.mounted {
			break
		}
		if c.mounted && d.deferFlush && !d.paged() {
			r := call(d.gate, 6, 6, 0, 0, journalMode, uint64(c.phase))
			if r != 0 {
				return d.suspend(c, r)
			}
		} else if r := d.flush(); r != 0 {
			return r
		}
	}
	return 0
}

func (d volume) sync(count uint64, mounted bool) uint64 {
	c := cursor{count: count, mounted: mounted}
	return d.run(&c)
}

// Checkpoint coalesces consecutive home blocks. Replaying these writes any
// number of times is safe while the committed journal remains published.
// remaining includes block zero. sync independently counted the bitmap;
// replay checked the tag count against a second scan before getting here.
func (d volume) checkpoint(remaining uint64) uint64 {
	if r := d.writeHomes(remaining); r != 0 {
		return r
	}
	return d.flush()
}

func (d volume) writeHomes(remaining uint64) uint64 {
	var next uint64
	return d.writeRanges(&next, &remaining, false)
}

// Keep exactly the same ascending, coalesced requests for replay, inline
// checkpoints and deferred writes. A cursor never retains a page pointer.
func (d volume) writeRanges(next, remaining *uint64, detach bool) uint64 {
	for *remaining != 0 {
		first := *next
		if first != 0 {
			first = d.nextDirty(first)
			if first >= d.blocks {
				return corrupt
			}
		}
		end := first + 1
		for end < d.blocks && end-first < (4<<20)/block && d.dirty(end) {
			end++
		}
		if end-first > *remaining {
			return corrupt
		}
		*remaining -= end - first
		*next = end
		pos, n := first*block, (end-first)*block
		if detach {
			if r := call(d.gate, 6, 5, pos, n, homeMode, 4); r != 0 {
				return r
			}
		} else if r := d.transfer(5, pos, n); r != 0 {
			return r
		}
	}
	return 0
}

func (d volume) finish(sequence uint32, mounted bool) uint64 {
	c := cursor{sequence: sequence, mounted: mounted, phase: retireLog}
	return d.run(&c)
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
