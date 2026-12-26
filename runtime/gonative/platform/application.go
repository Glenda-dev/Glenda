//go:build glenda

package platform

import (
	"encoding/binary"
	"io"
	"runtime"
	"syscall"
	"unsafe"
)

// Application is a local launch grant for the image approved at /bin/work.
// Its heap is private. A message may only access it until the reply settles.
type Application struct {
	Epoch uint64
	web   bool
}
type Message struct {
	Ticket, PID, TID, Handle uint64
	web                      bool
	Method                   uint32
	Payload                  []byte
}
type Event uint64

const (
	Idle Event = iota
	Request
	Exited
	Checkpoint
	Prepared
	Installed
	Retired
	EventPoolReady
	EventDrained
)

func Launch() (*Application, error) {
	epoch, err := invoke(0x210, 0, 0, 0, 0)
	if err != nil {
		return nil, err
	}
	if epoch == 0 {
		return nil, syscall.EPROTO
	}
	return &Application{Epoch: uint64(epoch)}, nil
}

func (a *Application) Poll() (Event, Message, error) {
	var b [112]byte
	op := uintptr(0x211)
	if a.web {
		op = 0x241
	}
	event, err := invoke(op, uintptr(unsafe.Pointer(&b[0])), uintptr(len(b)), 0, 0)
	if err != nil {
		return Idle, Message{}, err
	}
	word := func(i int) uint64 { return binary.LittleEndian.Uint64(b[8*i:]) }
	m := Message{Ticket: word(0), PID: word(1), TID: word(2), web: a.web}
	switch Event(event) {
	case Request:
		if m.Ticket == 0 || m.PID == 0 || m.TID == 0 || word(3)>>32 != 0 || word(4) < 8 || word(4) > 64 || !a.web && word(5) != a.Epoch || a.web && (m.PID < 2 || m.PID > 64 || m.TID > 64 || word(5) != ((m.PID-1)<<56|1)) {
			return Idle, Message{}, syscall.EPROTO
		}
		m.Method = uint32(word(3))
		m.Handle = word(6)
		m.Payload = b[48 : 48+word(4)]
	case EventPoolReady, EventDrained:
		if !a.web {
			return Idle, Message{}, syscall.EPROTO
		}
	case Idle, Exited, Checkpoint, Prepared, Installed, Retired:
	default:
		return Idle, Message{}, syscall.EPROTO
	}
	return Event(event), m, nil
}
func (m Message) access(op uintptr, offset uint64, b []byte) error {
	if len(b) == 0 {
		return nil
	}
	n, err := invoke(op, uintptr(m.Ticket), uintptr(offset), uintptr(unsafe.Pointer(&b[0])), uintptr(len(b)))
	runtime.KeepAlive(b)
	if err != nil {
		return err
	}
	if int(n) != len(b) {
		return io.ErrUnexpectedEOF
	}
	return nil
}
func (m Message) Read(offset uint64, dst []byte) error  { return m.access(0x213, offset, dst) }
func (m Message) Write(offset uint64, src []byte) error { return m.access(0x214, offset, src) }
func (m Message) Revoke(port, claim uint64) error {
	_, err := invoke(0x215, uintptr(m.Ticket), uintptr(port), uintptr(claim), 0)
	return err
}

func (m Message) Complete(status int64, business, value uint64, payload []byte) error {
	// Core UNKNOWN is expressible by Abort. A refused downstream session
	// leaves the caller's own B2 intact. Map that failure to the IDL binding.
	switch status {
	case 0:
	case -20:
	case -5, -14:
		status = 0
		business = ^uint64(1)
	case -7:
		status = 0
		business = ^uint64(2)
	default:
		return syscall.EPROTO
	}
	if len(payload) > 64 || len(payload) != 0 && value != 0 || business != 0 && (value != 0 || len(payload) != 0) {
		return syscall.EINVAL
	}
	var b [104]byte
	for i, x := range [...]uint64{m.Ticket, uint64(status), business, value, uint64(len(payload))} {
		binary.LittleEndian.PutUint64(b[i*8:], x)
	}
	copy(b[40:], payload)
	op := uintptr(0x212)
	if m.web {
		op = 0x242
	}
	_, err := invoke(op, uintptr(unsafe.Pointer(&b[0])), uintptr(len(b)), 0, 0)
	runtime.KeepAlive(&b)
	return err
}
