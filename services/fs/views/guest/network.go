package guest

func (b *buffer) hex(pos, value, width uint64) uint64 {
	const digits = "0123456789ABCDEF"
	for j := width; j > 0; j-- {
		b[pos] = digits[value>>(4*(j-1))&15]
		pos++
	}
	return pos
}
func (b *buffer) mac(pos, value uint64) uint64 {
	const digits = "0123456789abcdef"
	for j := 0; j < 6; j++ {
		if j != 0 {
			b[pos] = ':'
			pos++
		}
		b[pos], b[pos+1] = digits[value>>4&15], digits[value&15]
		pos += 2
		value >>= 8
	}
	return pos
}
func (b *buffer) ip(pos, value uint64) uint64 {
	for j := 3; j >= 0; j-- {
		if j != 3 {
			b[pos] = '.'
			pos++
		}
		pos = b.decimal(pos, value>>(j*8)&255)
	}
	return pos
}
func (b *buffer) route(pos, address uint64) uint64 {
	for j := 0; j < 4; j++ {
		pos = b.hex(pos, address, 2)
		address >>= 8
	}
	return pos
}

func (p *page) networkReport(base uint64) uint64 {
	// The network stack can pump packets at each gateway call. Fetch the
	// whole report in one turn, then reuse the loan for formatted output.
	b := p.data()
	var v [19]uint64
	if base == sysState || base == sysCarrier {
		v[0] = call(p[0], 13, 14, 0, 0, 0, 0)
		if int64(v[0]) < 0 {
			return v[0]
		}
	} else {
		n := call(p[0], 13, 14, 14, 0, 0, 0)
		if int64(n) < 0 {
			return n
		}
		if n != 18*8 {
			return ioError
		}
		for k := 1; k < len(v); k++ {
			for j := 0; j < 8; j++ {
				v[k] |= uint64(b[8*(k-1)+j]) << (8 * j)
			}
		}
	}
	var i uint64
	switch base {
	case sysMAC:
		i = b.mac(0, v[1])
	case sysLoMAC:
		i = b.mac(0, 0)
	case sysIndex:
		i = b.text(0, "2")
	case sysLoIndex:
		i = b.text(0, "1")
	case sysMTU:
		i = b.decimal(0, v[12])
	case sysLoMTU:
		// Linux persona SIOCGIFMTU exposes the logical loopback MTU.
		i = b.text(0, "65536")
	case sysCarrier:
		i = b.decimal(0, v[0]&1)
	case sysState, sysLoState:
		if base == sysLoState || v[0]&1 != 0 {
			i = b.text(0, "up")
		} else {
			i = b.text(0, "down")
		}
	case sysRX:
		i = b.decimal(0, v[6])
	case sysTX:
		i = b.decimal(0, v[7])
	case sysDrops:
		i = b.decimal(0, v[10])
	case sysLoRX, sysLoTX:
		i = b.decimal(0, v[11])
	case sysRXBytes:
		i = b.decimal(0, v[14])
	case sysTXBytes:
		i = b.decimal(0, v[15])
	case sysLoRXBytes, sysLoTXBytes:
		i = b.decimal(0, v[16])
	case procNetDev:
		i = b.text(0, "Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n")
		for j := 0; j < 2; j++ {
			rx, tx, drops := v[11], v[11], v[18]
			rxBytes, txBytes, txDrops := v[16], v[16], uint64(0)
			if j == 0 {
				i = b.text(i, "    lo: ")
			} else {
				i = b.text(i, "  eth0: ")
				rx, tx, drops = v[6], v[7], v[10]
				rxBytes, txBytes, txDrops = v[14], v[15], v[17]
			}
			for k := 0; k < 16; k++ {
				val := uint64(0)
				if k == 0 {
					val = rxBytes
				} else if k == 8 {
					val = txBytes
				} else if k == 11 {
					val = txDrops
				} else if k == 1 {
					val = rx
				} else if k == 3 {
					val = drops
				} else if k == 9 {
					val = tx
				}
				i = b.decimal(b.text(i, " "), val)
			}
			i = b.text(i, "\n")
		}
		return i
	case procNetRoute:
		i = b.text(0, "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n")
		if v[4] != 0 {
			i = b.route(b.text(i, "eth0\t00000000\t"), v[4])
			i = b.text(i, "\t0003\t0\t0\t0\t00000000\t0\t0\t0\n")
		}
		if v[2] != 0 && v[3] <= 32 {
			mask := uint64(0xffffffff) << (32 - v[3])
			i = b.route(b.text(i, "eth0\t"), v[2]&mask)
			i = b.route(b.text(i, "\t00000000\t0001\t0\t0\t0\t"), mask)
			i = b.text(i, "\t0\t0\t0\n")
		}
		return i
	case procARP:
		i = b.text(0, "IP address       HW type     Flags       HW address            Mask     Device\n")
		if v[8] != 0 {
			i = b.mac(b.text(b.ip(i, v[8]), " 0x1 0x2 "), v[9])
			i = b.text(i, " * eth0\n")
		}
		return i
	default:
		return ^uint64(94)
	}
	return b.text(i, "\n")
}
