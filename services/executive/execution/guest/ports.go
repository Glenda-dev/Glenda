package guest

var joinBlock [6]uint64

// Only the Port owner controls are public. Reservation and publication are
// privileged calls from the carrier after authentication and copy validation.
func portRequest(p *[32]uint64) {
	h, op, n := p[6], p[4], p[5]
	var r uint64
	if h == 15 {
		if op != 1 || n != 28 || narrow(p, 24) == 0 {
			p[14] = 1
			return
		}
		r = call(p[0], 21, 80, narrow(p, 24), 0, 0, 0)
	} else {
		switch {
		case op == 1 && n == 48 && p[11] == 48:
			if p[10] != 0 {
				p[14] = 4
				return
			}
			va := call(p[0], 0, 18, 0, 0, 0, 0)
			if va == 0 || va&7 != 0 || va > ^uint64(4095) {
				p[14] = 4
				return
			}
			w := (*residentWindow)(residentPtr(va))
			if w[500] != 0x31414e47 {
				p[14] = 2
				return
			}
			r = call(p[0], 21, 83, h, p[9], 0, 0)
			if r == 0 {
				acknowledgeClaim(p, p[9])
				for i := 0; i < 8; i++ {
					p[17+i] = w[8+i]
				}
				p[16] = 64
			}
		case op == 3 && n == 16:
			r = call(p[0], 21, 84, h, p[7], 0, 0)
			if r == 0 {
				acknowledgeClaim(p, p[7])
			}
		case op == 6 && n == 24:
			r = call(p[0], 0, 32, h, 0, p[7], p[8])
		case op == 7 && n == 24:
			r = call(p[0], 21, 85, h, p[7], p[8], 0)
		case op == 9 && n == 24:
			r = call(p[0], 21, 87, h, 0, 0, 0)
		default:
			p[14] = 4
			return
		}
	}
	if int64(r) < 0 {
		p[14] = 0 - r
		if p[14] > 11 {
			p[14] = 4
		}
	} else {
		p[15] = r
	}
}
