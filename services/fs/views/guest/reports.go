package guest

func (p *page) status(base, state, length uint64) uint64 {
	b := p.data()

	var i uint64
	switch base {
	case procNetDev, procNetRoute, procARP, sysMAC, sysLoMAC, sysIndex, sysLoIndex, sysMTU, sysLoMTU, sysState, sysLoState, sysCarrier, sysRX, sysTX, sysDrops, sysLoRX, sysLoTX, sysRXBytes, sysTXBytes, sysLoRXBytes, sysLoTXBytes:
		i = p.networkReport(base)
		if int64(i) < 0 {
			return i
		}
	case procMeminfo:
		total := call(p[0], 0, 20, 0, 0, 0, 0)
		free := call(p[0], 0, 20, 1, 0, 0, 0)
		if int64(total) < 0 {
			return total
		}
		if int64(free) < 0 {
			return free
		}
		i = b.decimal(b.text(0, "MemTotal:       "), total/1024)
		i = b.decimal(b.text(i, " kB\nMemFree:        "), free/1024)
		i = b.decimal(b.text(i, " kB\nMemAvailable:   "), free/1024)
		i = b.text(i, " kB\nSwapTotal:      0 kB\nSwapFree:       0 kB\n")
	case procUptime:
		now := call(p[0], 0, 7, 0, 0, 0, 0)
		if int64(now) < 0 {
			return now
		}
		i = b.text(b.decimal(0, now/1000000000), ".")
		b[i], b[i+1] = '0'+byte(now/100000000%10), '0'+byte(now/10000000%10)
		i = b.text(i+2, " 0.00\n")
	case procStat:
		// The kernel accounts the single dispatch CPU, including WFI. Copy
		// all six words before rendering into the same loan.
		n := call(p[0], 0, 20, 9, 0, 0, 0)
		if int64(n) < 0 {
			return n
		}
		var counters [6]uint64
		if n != uint64(len(counters)*8) {
			return ioError
		}
		for k := range counters {
			for j := 0; j < 8; j++ {
				counters[k] |= uint64(b[8*k+j]) << (8 * j)
			}
		}
		for j := 0; j < 2; j++ {
			if j == 0 {
				i = b.text(i, "cpu  ")
			} else {
				i = b.text(i, "cpu0 ")
			}
			i = b.decimal(i, counters[0])
			i = b.decimal(b.text(i, " 0 "), counters[1])
			i = b.decimal(b.text(i, " "), counters[2])
			i = b.text(i, " 0 0 0 0 0 0\n")
		}
		i = b.decimal(b.text(i, "intr "), counters[3])
		i = b.decimal(b.text(i, "\nctxt "), counters[4])
		i = b.decimal(b.text(i, "\nbtime "), counters[5])
		i = b.text(i, "\n")
	case procCPU:
		cpus := call(p[0], 0, 20, 4, 0, 0, 0)
		if int64(cpus) < 0 {
			return cpus
		}
		if cpus == 0 || cpus > 64 || (p[1] != 62 && p[1] != 183 && p[1] != 243 && p[1] != 258) {
			return ioError
		}
		for j := uint64(0); j < cpus; j++ {
			i = b.decimal(b.text(i, "processor\t: "), j)
			if p[1] == 62 {
				i = b.text(i, "\nmodel name\t: x86_64\n\n")
			} else if p[1] == 183 {
				i = b.text(i, "\nCPU architecture: 8\n\n")
			} else if p[1] == 258 {
				i = b.text(i, "\nmodel name\t: loongarch64\n\n")
			} else {
				i = b.text(i, "\nmodel name\t: riscv64\n\n")
			}
		}
	case procHost, procDomain:
		i = p.label(base-procHost, 0, 0)
		i = b.text(i, "\n")
	case procHotplug:
		for i < hotplugLen {
			b[i] = hotplug[i]
			i++
		}
		i = b.text(i, "\n")
	case procVersion:
		i = b.text(0, "Linux version 6.6.0-glenda (Glenda)\n")
	case procOSType:
		i = b.text(0, "Linux\n")
	case procRelease:
		i = b.text(0, "6.6.0-glenda\n")
	case procDevices:
		i = b.text(0, "Character devices:\n  1 mem\n  4 ttyS\n  5 tty\n136 pts\n\nBlock devices:\n252 virtblk\n")
	case procPartitions, sysVdaSize:
		size := call(p[0], 0, 20, 5, 0, 0, 0)
		if int64(size) < 0 {
			return size
		}
		if base == sysVdaSize {
			i = b.text(b.decimal(0, size/512), "\n")
		} else {
			i = b.decimal(b.text(0, "major minor  #blocks  name\n\n 252        0 "), size/1024)
			i = b.text(i, " vda\n")
		}
	case sysVdaDev:
		i = b.text(0, "252:0\n")
	case procFilesystems:
		i = b.text(0, "\text4\nnodev\tproc\nnodev\tsysfs\nnodev\tdevtmpfs\nnodev\tdevpts\nnodev\ttmpfs\n")
	case procBootID:
		n := call(p[0], 0, 20, 11, 0, 0, 0)
		if int64(n) < 0 {
			return n
		}
		if n != 16 {
			return ioError
		}
		// Expand in reverse so the input and output can share the loan.
		const digits = "0123456789abcdef"
		i = 36
		b[i] = '\n'
		for j := 16; j > 0; j-- {
			if j == 4 || j == 6 || j == 8 || j == 10 {
				i--
				b[i] = '-'
			}
			v := b[j-1]
			b[i-2], b[i-1] = digits[v>>4], digits[v&15]
			i -= 2
		}
		return 37
	case procCmdline:
		n := call(p[0], 0, 20, 6, 0, 0, 0)
		if int64(n) < 0 || n > 1023 {
			return invalid
		}
		i = b.text(n, "\n")
	case procTaskEnv, procTaskCmd:
		if length > 4096 {
			return invalid
		}
		return length
	case procStatus, procTaskStat, procTaskComm:
		if length > 15 {
			return invalid
		}
		if base == procTaskComm {
			for j := uint64(0); j < length; j++ {
				b[j] = b[4096+j]
			}
			return b.text(length, "\n")
		}
		if base == procStatus {
			i = b.text(0, "Name:\t")
		} else {
			i = b.text(b.decimal(0, p[8]), " (")
		}
		for j := uint64(0); j < length; j++ {
			b[i] = b[4096+j]
			i++
		}
		if base == procTaskStat {
			i = b.text(i, ") ")
			if state == 3 {
				i = b.text(i, "Z")
			} else if state == 2 {
				i = b.text(i, "T")
			} else {
				i = b.text(i, "R")
			}
			for k := 4; k <= 52; k++ {
				v := uint64(0)
				if k <= 6 {
					v = p[k+5]
				} else if k == 18 {
					v = uint64(20 + int64(p[18]))
				} else if k == 19 {
					if int64(p[18]) < 0 {
						i = b.decimal(b.text(i, " -"), -p[18])
						continue
					}
					v = p[18]
				} else if k == 20 {
					v = 1
				} else if k == 22 {
					v = p[16]
				}
				i = b.decimal(b.text(i, " "), v)
			}
			i = b.text(i, "\n")
		} else {
			i = b.text(i, "\nState:\t")
			if state == 3 {
				i = b.text(i, "Z (zombie)")
			} else if state == 2 {
				i = b.text(i, "T (stopped)")
			} else {
				i = b.text(i, "R (running)")
			}
			i = b.decimal(b.text(i, "\nTgid:\t"), p[8])
			i = b.decimal(b.text(i, "\nPid:\t"), p[8])
			i = b.decimal(b.text(i, "\nPPid:\t"), p[9])
			for k := 12; k <= 13; k++ {
				if k == 12 {
					i = b.text(i, "\nUid:")
				} else {
					i = b.text(i, "\nGid:")
				}
				i = b.decimal(b.text(i, "\t"), p[k])
				for j := 0; j < 3; j++ {
					i = b.decimal(b.text(i, "\t"), p[k+2])
				}
			}
			i = b.decimal(b.text(i, "\nVmLck:\t"), (p[17]>>32)*4)
			i = b.text(i, " kB\nThreads:\t1\n")
		}
	default:
		return ^uint64(94)
	}
	return i
}

var hotplug [256]byte
var hotplugLen uint64

func (p *page) writeReport(node, count uint64) uint64 {
	if p[28] != 0 {
		return ^uint64(0)
	}
	length := count
	if length > 0 && p.data()[length-1] == '\n' {
		length--
	}
	switch node {
	case procHost, procDomain:
		if rc := p.label(node-procHost, 1, length); int64(rc) < 0 {
			return rc
		}
	case procHotplug:
		if length > 255 {
			return invalid
		}
		for i := uint64(0); i < length; i++ {
			hotplug[i] = p.data()[i]
		}
		hotplugLen = length
	default:
		return readOnly
	}
	return count
}
