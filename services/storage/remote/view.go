package remote

import (
	"context"
	"io"
	"slices"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// A static-content mount has its own pre-authorized read-only branch. Both
// roles must explicitly provision it. Block 1.2 requests and replies are
// unchanged. A regular read-only client continues to see live writes.
const viewBranch = uint64(1 << 61)
const pageBytes = 4096
const viewPages = 256

// EnableReadView must precede Attach. It grants B one concurrent point-in-time
// read view of C's volume, fenced by the same volume generation as live I/O.
func (x *Exercise) EnableReadView() { x.views = true }

func (x *Exercise) OpenReadView(ctx context.Context) (*Client, error) {
	if !x.views || x.self != 2 {
		return nil, control.ErrDenied
	}
	return x.openBlocks(ctx, true, true)
}

// The endpoint lock serializes binding, reads, preimage capture and writes.
// Readers can still miss in their local caches after a write, so the device
// preserves each page before its first modification. Never evict preimages.
// If the bounded store is full the mutation is rejected before device I/O.
type snapshot struct {
	ticket uint64
	before map[int64][]byte
}

func (v *snapshot) capture(d io.ReaderAt, off, length int64) error {
	start, end := off/pageBytes, (off+length-1)/pageBytes
	missing := 0
	for page := start; page <= end; page++ {
		if v.before[page] == nil {
			missing++
		}
	}
	if len(v.before)+missing > viewPages {
		return control.ErrAgain
	}
	for page := start; page <= end; page++ {
		if v.before[page] != nil {
			continue
		}
		data := make([]byte, pageBytes)
		if n, err := d.ReadAt(data, page*pageBytes); err != nil || n != len(data) {
			return io.ErrUnexpectedEOF
		}
		v.before[page] = data
	}
	return nil
}

func (v *snapshot) restore(data []byte, off int64) {
	for len(data) != 0 {
		pos := int(off % pageBytes)
		n := min(pageBytes-pos, len(data))
		if page := v.before[off/pageBytes]; page != nil {
			copy(data[:n], page[pos:pos+n])
		}
		data, off = data[n:], off+int64(n)
	}
}

// Called with Endpoint.mu held. One ticket retains the generation across all
// cache hits. Method 30 must observe it until the view has been closed.
func (e *Endpoint) pin(s *session) error {
	if e.view != nil || e.cfg.Size%pageBytes != 0 || !slices.Equal(s.bind.Methods, []uint32{1, 2}) {
		return control.ErrDenied
	}
	ticket, err := e.volume.Begin(s.writer)
	if err != nil {
		return err
	}
	e.view = &snapshot{ticket: ticket, before: make(map[int64][]byte)}
	s.view = e.view
	return nil
}

func (e *Endpoint) forget(k sessionKey) {
	if s := e.sessions[k]; s != nil && s.view != nil {
		if s.view != e.view || e.volume.Finish(s.view.ticket) != nil {
			panic("unbalanced read view pin")
		}
		e.view = nil
	}
	delete(e.sessions, k)
}

// Cache entries are copied out of completed Portal transfers, private to
// one binding and never forwarded to a replacement mount or association.
type readCache struct {
	pages map[int64][]byte
	order [viewPages]int64
	next  int
	stats CacheStats
}
type CacheStats struct {
	Generation, HitBytes, MissBytes, FetchedBytes, Fetches, Evictions uint64
}

func (c *Client) CacheStats() CacheStats {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.cache == nil {
		return CacheStats{}
	}
	return c.cache.stats
}

func (r *readCache) put(page int64, data []byte) {
	if len(r.pages) == viewPages {
		delete(r.pages, r.order[r.next])
		r.stats.Evictions++
	}
	r.order[r.next] = page
	r.next = (r.next + 1) % viewPages
	r.pages[page] = slices.Clone(data)
}

// read coalesces adjacent misses in one caller's requested range. Rounding
// to a volume page is permitted only for a whole-device read grant.
func (r *readCache) read(out []byte, off, size int64, fetch func([]byte, int64) error) (int, error) {
	n := 0
	for n < len(out) {
		if off >= size {
			return n, io.EOF
		}
		page, pos := off/pageBytes, off%pageBytes
		if data := r.pages[page]; data != nil {
			k := copy(out[n:], data[pos:])
			r.stats.HitBytes += uint64(k)
			off += int64(k)
			n += k
			continue
		}
		end := min(size, off+min(int64(len(out)-n), size-off))
		pages := int64(1)
		for pages < maxPart/pageBytes && (page+pages)*pageBytes < end && r.pages[page+pages] == nil {
			pages++
		}
		data := make([]byte, pages*pageBytes)
		if err := fetch(data, page*pageBytes); err != nil {
			return n, err
		}
		for i := int64(0); i < pages; i++ {
			r.put(page+i, data[i*pageBytes:(i+1)*pageBytes])
		}
		k := copy(out[n:], data[pos:])
		r.stats.Fetches++
		r.stats.FetchedBytes += uint64(len(data))
		r.stats.MissBytes += uint64(k)
		off += int64(k)
		n += k
	}
	return n, nil
}

func (c *Client) readView(p []byte, off int64) (int, error) {
	if err := c.ctx.Err(); err != nil {
		return 0, err
	}
	if c.closed || c.key.link != c.e.association(c.peer) || !c.e.cfg.Authorize(c.peer, c.binding, 2) {
		return 0, portal.ErrDenied
	}
	select {
	case <-c.key.link.Done():
		return 0, portal.ErrClosed
	default:
	}
	return c.cache.read(p, off, c.size, func(dst []byte, at int64) error {
		_, err := c.invoke(2, dst, at)
		return err
	})
}
