// Package manager is the scalar single-instance deployment of Chimera.
// Both placements run this exact leaf. Its supervisor copies the arguments
// into a private mailbox and never lends it the monitor's RAM/device gate.
package manager

const (
	Install = 1 + iota
	Prepare
	Start
	Observed
	Stop
	Drain
	Status
	Snapshot
	Reserve
	Publish
	Open
	Release
	Settle
	Issue
	Authorize
	StageGrant
	ConfirmGrant
	RevokeGrant
)
const (
	Invalid = 1 + iota
	Denied
	Unsupported
	Stale
	Busy
	NoResource
	Closed
	Conflict
)
const (
	Prepared = 1 + iota
	Starting
	Running
	Pausing
	Paused
	Stopping
	Stopped
	Isolated
)
const (
	audit = 1 << iota
	launch
	operator
	report
)

type Manager struct {
	access                                     Authority
	revision, visible                          uint64
	devices                                    Resources
	tokens                                     [3]uint64
	view                                       uint64
	mode, backend, cpus, image, aux, resources uint64
	digest                                     [8]uint64
	instance, generation, state, seq           uint64
	startReceipt, stopReceipt                  [3]uint64
}

// Private supervisor dispatch, separate from a Native B2 packet. No field
// accepts a pointer, CSpace handle, broader mask or alternate principal.
// [0..8] opcode, subject, scope, instance, generation, seq, op, evidence,
// blockers. [9..15] mode, backend, machine, CPUs, RAM, image/aux sizes.
// [16..23] SHA-256s. [24] approved resource mask, [25] live resource mask,
// [26] policy revision, [27] active view. [28..31] results.
func (m *Manager) Dispatch(w *[32]uint64) uint64 {
	for i := 28; i < 32; i++ {
		w[i] = 0
	}
	if w[1] != 1 || w[2] & ^uint64(15) != 0 || w[2] == 0 {
		return Denied
	}
	if w[0] >= Issue && w[0] <= RevokeGrant {
		return m.accessCommand(w)
	}
	if w[0] >= Snapshot && w[0] <= Settle {
		return m.deviceCommand(w)
	}
	if w[3] == 0 || w[4] == 0 || w[26] != 1 || w[27] != 1 {
		return Stale
	}
	if w[0] == Install {
		if m.state != 0 || m.mode != 0 {
			return Conflict
		}
		if w[2] != report || w[5]|w[6]|w[7]|w[8] != 0 {
			return Denied
		}
		if (w[9] != 1 && w[9] != 2) || w[10] < 1 || w[10] > 3 || w[11] != 183 || w[13] != 512<<20 {
			return Unsupported
		}
		if w[14] == 0 || w[14] > w[13] || w[15] > w[13]-w[14] || w[16]|w[17]|w[18]|w[19] == 0 {
			return Invalid
		}
		if w[10] == 1 {
			if w[12] != 2 || w[15] == 0 || w[20]|w[21]|w[22]|w[23] == 0 {
				return Invalid
			}
		} else if w[12] != 1 || w[15]|w[20]|w[21]|w[22]|w[23] != 0 {
			return Invalid
		}
		if w[24] != 7 || w[25] != 7 || m.visible != 7 || m.revision == 0 {
			return Denied
		}
		if rc := m.access.activate(Key{w[3], w[4]}); rc != 0 {
			return rc
		}
		m.instance, m.generation = w[3], w[4]
		m.mode, m.backend, m.cpus, m.image, m.aux, m.resources = w[9], w[10], w[12], w[14], w[15], w[24]
		for i := 0; i < 8; i++ {
			m.digest[i] = w[16+i]
		}
	} else {
		if w[3] != m.instance || w[4] != m.generation || w[9] != m.mode || w[10] != m.backend || w[11] != 183 || w[12] != m.cpus || w[13] != 512<<20 || w[14] != m.image || w[15] != m.aux || w[24] != m.resources {
			return Stale
		}
		for i := 0; i < 8; i++ {
			if m.digest[i] != w[16+i] {
				return Stale
			}
		}
		required := uint64(report)
		switch w[0] {
		case Status:
			required = audit
		case Prepare:
			required = launch
		case Start, Stop:
			required = operator
		case Observed, Drain:
		default:
			return Unsupported
		}
		if w[2] != required {
			return Denied
		}
		if w[0] != Status {
			if w[0] == Start || w[0] == Stop {
				if w[6] == 0 || w[7]|w[8] != 0 {
					return Invalid
				}
				r := &m.startReceipt
				other := &m.stopReceipt
				if w[0] == Stop {
					r, other = other, r
				}
				if w[6] == other[0] {
					return Conflict
				}
				if w[6] == r[0] {
					if w[5] != r[1] {
						return Conflict
					}
					w[28], w[29], w[30], w[31] = m.state, m.seq, r[2], m.generation
					return 0
				}
			} else if w[6] != 0 {
				return Invalid
			}
			if m.state == Stopped {
				return Closed
			}
			if w[5] != m.seq {
				return Stale
			}
			if w[25] != m.resources && w[0] != Stop && w[0] != Drain {
				return Denied
			}
			switch w[0] {
			case Prepare:
				if m.state != 0 || w[7]|w[8] != 0 {
					return Busy
				}
				if rc := m.reserveDevices(); rc != 0 {
					return rc
				}
				m.state = Prepared
			case Start:
				if m.state != Prepared {
					return Busy
				}
				if rc := m.publishDevices(); rc != 0 {
					return rc
				}
				m.state = Starting
				m.startReceipt = [3]uint64{w[6], m.seq, m.seq + 1}
			case Observed:
				if m.state != Starting || w[7] != m.backend || w[8] != 0 {
					return Busy
				}
				m.state = Running
			case Stop:
				if m.state < Prepared || m.state >= Stopping {
					return Busy
				}
				m.access.seal()
				m.state = Stopping
				m.stopReceipt = [3]uint64{w[6], m.seq, m.seq + 1}
			case Drain:
				if m.state != Stopping && m.state != Isolated || w[7] != 1 || w[8] > 63 {
					return Busy
				}
				if rc := m.drainDevices(w[8]); rc != 0 {
					return rc
				}
				m.state = Stopped
				if w[8] != 0 {
					m.state = Isolated
				}
			}
			m.seq++
		}
	}
	w[28], w[29], w[30], w[31] = m.state, m.seq, m.seq, m.generation
	return 0
}
