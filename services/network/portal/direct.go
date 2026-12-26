package portal

import (
	"context"
	"errors"
	"time"
)

// Registration is a temporary device permission over one staging area.
// Revoke returns a private copy for WRITE registrations after deregistration.
type Registration interface {
	Window() Window
	Revoke() ([]byte, error)
}
type Staging interface {
	ExposeRead([]byte) (Registration, error)
	ExposeWrite(int) (Registration, error)
	Read(Window, []byte) error
	Write(Window, []byte) error
}

func (a *Association) staging(id uint8) Staging {
	if a.cfg.Profile != 1 || a.lanes[id] == nil {
		return nil
	}
	d, _ := a.lanes[id].rc.(Staging)
	return d
}

// Direct stages approved data using one RDMA WRITE (2) or READ (3). A
// failure never switches to copying. Only the device adapter interprets keys.
func (a *Association) Direct(ctx context.Context, parent Frame, t Transfer, data []byte) (Token, error) {
	return a.direct(ctx, parent, t, data, nil)
}

// DirectWritePending runs pending only for an authorized WRITE after the
// receiver registered its staging area and before the single data transfer.
// No device key escapes the adapter. The callback may query progress on
// the reservation. Failure closes the association to drain the registration.
func (a *Association) DirectWritePending(ctx context.Context, parent Frame, t Transfer, data []byte, pending func(Token) error) (Token, error) {
	if pending == nil || t.Mode != 2 {
		return Token{}, ErrProtocol
	}
	return a.direct(ctx, parent, t, data, pending)
}

func (a *Association) direct(ctx context.Context, parent Frame, t Transfer, data []byte, pending func(Token) error) (Token, error) {
	start := time.Now()
	lane := BusinessLane
	if t.Purpose == 5 {
		lane = ControlLane
	}
	d := a.staging(lane)
	if d == nil {
		return Token{}, ErrDenied
	}
	if (t.Mode != 2 && t.Mode != 3) || !t.valid(parent, lane) || t.Bytes != uint64(len(data)) {
		return Token{}, ErrProtocol
	}
	body := t.encode()
	var source Registration
	if t.Mode == 3 {
		var err error
		source, err = d.ExposeRead(data)
		if err != nil {
			return Token{}, err
		}
		w, err := source.Window().MarshalBinary()
		if err != nil {
			a.Close()
			return Token{}, err
		}
		body = append(body, w...)
	}
	reply, e := a.transfer(ctx, lane, parent, Begin, body, start)
	if e != nil {
		if source != nil {
			if errors.Is(e, ErrUnknown) {
				a.Close()
			} else if _, err := source.Revoke(); err != nil {
				a.Close()
				return Token{}, err
			}
		}
		return Token{}, e
	}
	if t.Mode == 2 && len(reply) != 40 || t.Mode == 3 && len(reply) != 16 || !getToken(reply).Valid() {
		a.Close()
		return Token{}, ErrProtocol
	}
	token := getToken(reply)
	if t.Mode == 2 {
		w, err := ParseWindow(reply[16:])
		if err != nil || w.Bytes != t.Bytes {
			a.Close()
			return token, ErrProtocol
		}
		if pending != nil {
			if err = pending(token); err != nil {
				a.Close()
				return token, errors.Join(ErrUnknown, err)
			}
			if err = ctx.Err(); err != nil {
				a.Close()
				return token, errors.Join(ErrUnknown, err)
			}
		}
		if err = d.Write(w, data); err != nil {
			a.Close()
			return token, errors.Join(err, ErrUnknown)
		}
	}
	end := make([]byte, 24)
	putToken(end, token)
	le.PutUint64(end[16:], t.Bytes)
	out, e := a.transfer(ctx, lane, parent, Seal, end, start)
	if e != nil || len(out) != 0 {
		a.Close()
		return token, errors.Join(ErrUnknown, e)
	}
	if source != nil {
		if _, e = source.Revoke(); e != nil {
			a.Close()
			return token, errors.Join(ErrUnknown, e)
		}
	}
	return token, nil
}
