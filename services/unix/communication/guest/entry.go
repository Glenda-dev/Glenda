// Package guest implements bounded byte-stream pipes for the file service.
// Its single authorized caller holds one reference per open description.
// The caller handles descriptor duplication, blocking and signal delivery.
package guest

import "unsafe"

const (
	capacity    = 8192
	atomicWrite = 4096
	badFD       = ^uint64(8)
	again       = ^uint64(10)
	fault       = ^uint64(13)
	invalid     = ^uint64(21)
	tableFull   = ^uint64(22)
	broken      = ^uint64(31)
)

type stream struct {
	generation, head, used  uint64
	data                    [capacity]byte
	reader, writer          uint64
	node, readSeq, writeSeq uint64
}

var streams [128]stream

func address(a uint64) unsafe.Pointer { return *(*unsafe.Pointer)(unsafe.Pointer(&a)) }

func allocate() uint64 {
	for i := 0; i < len(streams); i++ {
		s := &streams[i]
		if s.reader != 0 || s.writer != 0 || s.generation == 1<<56-1 {
			continue
		}
		s.generation++
		s.head, s.used = 0, 0
		s.reader, s.writer = 1, 1
		s.node, s.readSeq, s.writeSeq = 0, 0, 0
		return s.generation<<7 | uint64(i)
	}
	return tableFull
}

// Copy each side of the wrap point separately so the common aligned
// transfer performs no modulo, endpoint or slice checks per byte.
func (s *stream) transfer(b *[4 << 20]byte, pos, count uint64, write bool) {
	for done := uint64(0); done < count; {
		n := count - done
		if n > capacity-pos {
			n = capacity - pos
		}
		src, dst := unsafe.Pointer(&s.data[pos]), unsafe.Pointer(&b[done])
		if write {
			src, dst = dst, src
		}
		j := uint64(0)
		if (uintptr(src)|uintptr(dst))&7 == 0 {
			for ; j+32 <= n; j += 32 {
				*(*[4]uint64)(unsafe.Add(dst, j)) = *(*[4]uint64)(unsafe.Add(src, j))
			}
		}
		for ; j < n; j++ {
			*(*byte)(unsafe.Add(dst, j)) = *(*byte)(unsafe.Add(src, j))
		}
		pos = 0
		done += n
	}
}
func (s *stream) peek(b *[4 << 20]byte, count uint64) uint64 {
	if s.reader == 0 {
		return badFD
	}
	if count == 0 {
		return 0
	}
	if s.used == 0 && s.writer != 0 {
		return again
	}
	if count > s.used {
		count = s.used
	}
	s.transfer(b, s.head, count, false)
	return count
}

func (s *stream) consume(count uint64) uint64 {
	if s.reader == 0 {
		return badFD
	}
	if count > s.used {
		return invalid
	}
	s.head = (s.head + count) % capacity
	s.used -= count
	return count
}

func (s *stream) read(b *[4 << 20]byte, count uint64) uint64 {
	got := s.peek(b, count)
	if int64(got) <= 0 {
		return got
	}
	return s.consume(got)
}
func (s *stream) write(b *[4 << 20]byte, count uint64) uint64 {
	if s.writer == 0 {
		return badFD
	}
	if count == 0 {
		return 0
	}
	if s.reader == 0 {
		return broken
	}
	if space := capacity - s.used; count > space {
		if count <= atomicWrite || space == 0 {
			return again
		}
		count = space
	}
	s.transfer(b, (s.head+s.used)%capacity, count, true)
	s.used += count
	return count
}

// poll always reports POLLERR and POLLHUP independent of requested bits.
func (s *stream) poll(side, events uint64) uint64 {
	var mask uint64
	if side == 0 {
		if s.used != 0 {
			mask = events & 0x41
		}
		if s.writer == 0 {
			mask |= 0x10
		}
	} else {
		if s.used < capacity {
			mask = events & 0x104
		}
		if s.reader == 0 {
			mask |= 8
		}
	}
	return mask
}

// Entry is called synchronously on handle 11. The four arguments start at
// word 4. Op 1 allocates a reader and writer and returns their shared ID.
// Ops 2 and 3 take (id, count) and read/write the shared loan at word 2.
// Op 4 closes (id, side) where 0 is the reader and 1 the writer. Op 5 polls
// (id, side, events) and returns Linux poll bits. Op 6 returns queued bytes
// for id. Would-block returns -EAGAIN, with no retained loan or continuation.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return fault
	}
	p := (*[512]uint64)(address(arg))
	if op == 1 {
		return allocate()
	}
	id, b := p[4], p[5]
	if op == 9 {
		return openFIFO(p, id, b, p[6])
	}
	s := &streams[id&127]
	if id>>7 != s.generation || (s.reader == 0 && s.writer == 0) {
		return badFD
	}
	switch op {
	case 2, 3, 7:
		if p[2] == 0 || p[2] > ^uint64(0)-p[3] || b > p[3] || b > 4<<20 {
			return fault
		}
		data := (*[4 << 20]byte)(address(p[2]))
		if op == 7 {
			return s.peek(data, b)
		}
		if op == 2 {
			return s.read(data, b)
		}
		return s.write(data, b)
	case 4, 5:
		if b > 2 || b == 2 && (s.node == 0 || op == 5) || b != 1 && s.reader == 0 || b != 0 && s.writer == 0 {
			return badFD
		}
		if op == 5 {
			return s.poll(b, p[6])
		}
		if b != 1 {
			s.reader--
		}
		if b != 0 {
			s.writer--
		}
		return 0
	case 6:
		return s.used
	case 10:
		if s.node == 0 || b > 1 {
			return invalid
		}
		if b == 0 && s.writeSeq != p[6] || b == 1 && s.readSeq != p[6] {
			return 1
		}
		return 0
	// UnixFiles is the only caller. It serializes peek and consume within
	// one entry; neither operation retains a pointer to the loan.
	case 8:
		return s.consume(b)
	}
	return invalid
}
