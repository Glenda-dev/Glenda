//go:build glendaguest

package guestfiles_test

import "encoding/binary"

// File descriptor 3 is a newly opened, empty regular file. All addresses
// below are guest offsets; none of the host pointers are passed as IOCBs.
func (s *harness) checkAIO() {
	s.t.Helper()
	const handle, vec, write, read, events, timeout, payload, out = 40000, 40100, 40200, 40300, 40400, 40500, 40600, 40700
	put := func(at int, v uint64) { binary.LittleEndian.PutUint64(s.memory[at:], v) }
	get := func(at int) uint64 { return binary.LittleEndian.Uint64(s.memory[at:]) }
	event := func(at int, data, obj uint64, result int64) {
		s.t.Helper()
		if get(at) != data || get(at+8) != obj || int64(get(at+16)) != result || get(at+24) != 0 {
			s.t.Fatalf("bad io_event %x", s.memory[at:at+32])
		}
	}
	s.check(-14, 0, 2, 0)
	s.check(-22, 0, 0, handle)
	s.check(-11, 0, 1<<20, handle)
	s.check(0, 0, 2, handle)
	id := get(handle)
	s.check(-22, 0, 2, handle)
	s.linux[21] = 2
	s.check(-22, 1, id)
	s.linux[21] = 1
	s.check(0, 2, id, 0, 0)
	s.check(-22, 2, id, ^uint64(0), vec)
	s.check(-14, 2, id, 1, ^uint64(0))
	s.check(-14, 2, id, 1, vec)
	s.check(-22, 4, id, 2, 1, events, timeout)
	put(timeout+8, 1000000000)
	s.check(-22, 4, id, 1, 1, events, timeout)
	put(timeout+8, 1)
	s.check(0, 4, id, 1, 1, events, timeout)
	put(timeout+8, 0)
	s.check(4, 19, 0, 0x800)
	put(vec, write)
	put(vec+8, read)
	copy(s.memory[payload:], "real")
	const tag = 0xfedcba9876543210
	put(write, tag)
	put(write+8, 0xdead)
	put(write+16, 3<<32|1)
	put(write+24, payload)
	put(write+32, 4)
	put(write+40, 7)
	put(write+56, 3<<32|1)
	s.check(-22, 2, id, 1, vec) // non-eventfd
	put(write+56, 999<<32|1)
	s.check(-9, 2, id, 1, vec)
	put(write+56, 4<<32|1)
	put(out, ^uint64(1))
	s.check(8, 64, 4, out, 8)
	s.check(-11, 2, id, 1, vec)
	s.check(0, 62, 3, 0, 2) // none of these writes extended the file
	s.check(8, 63, 4, out, 8)
	put(read, 77)
	put(read+16, 3<<32|6) // unsupported opcode after valid prefix
	put(read+24, out)
	put(read+32, 4)
	put(read+40, 7)
	put(read+56, 4<<32|1)
	s.check(1, 2, id, 2, vec)
	if get(write+8) != 0 {
		s.t.Fatal("aio_key not cleared")
	}
	s.check(-22, 2, id, 1, vec+8)
	put(read+16, 3<<32)
	s.check(1, 2, id, 1, vec+8)
	if string(s.memory[out:out+4]) != "real" {
		s.t.Fatal("positioned data")
	}
	s.check(0, 62, 3, 0, 1)
	s.check(-11, 2, id, 1, vec)
	s.check(8, 63, 4, out, 8)
	if get(out) != 2 {
		s.t.Fatal("RESFD completion count", get(out))
	}
	s.check(-14, 3, id, 0, events)
	s.check(-22, 3, id, read, events)
	s.check(-14, 4, id, 0, 2, 0, 0)
	s.check(1, 4, id, 0, 2, 65504, 0) // fault in the second slot
	event(65504, tag, write, 4)
	put(write+24, 0)
	s.check(1, 2, id, 1, vec)
	s.check(2, 4, id, 2, 2, events, 0)
	event(events, 77, read, 4)
	event(events+32, tag, write, -14)
	s.check(8, 63, 4, out, 8)
	if get(out) != 1 {
		s.t.Fatal("missing error notification")
	}
	s.check(0, 4, id, 1, 1, events, timeout)
	s.check(0, 57, 4)
	s.check(0, 1, id)
	s.check(-22, 1, id)
	put(handle, 0)
	s.check(0, 0, 1, handle)
	s.check(-22, 2, id, 1, vec)
	s.check(0, 1, get(handle))
	// Occupy all three slots, drain part of the queue, and refill it over
	// several complete revolutions. The same iocb may be reused once done.
	put(handle, 0)
	s.check(0, 0, 3, handle)
	id = get(handle)
	put(read+56, 0)
	for i := uint64(1); i <= 13; i++ {
		put(read, i)
		s.check(1, 2, id, 1, vec+8)
		if i >= 3 && i%2 == 1 {
			s.check(-11, 2, id, 1, vec+8)
			s.check(2, 4, id, 2, 2, events, timeout)
			event(events, i-2, read, 4)
			event(events+32, i-1, read, 4)
		}
	}
	s.check(1, 4, id, 1, 3, events, timeout)
	event(events, 13, read, 4)
	s.check(0, 1, id)
	s.check(0, 46, 3, 0)
}
