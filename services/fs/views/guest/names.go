package guest

type label struct {
	data [64]byte
	n    uint64
}

var labels [2]label
var named bool

func (l *label) init(s string) {
	l.n = uint64(len(s))
	for i := 0; i < len(s); i++ {
		l.data[i] = s[i]
	}
}

func (p *page) label(selector, write, length uint64) uint64 {
	if selector > 1 || write > 1 {
		return invalid
	}
	if !named {
		labels[0].init("glenda")
		labels[1].init("(none)")
		named = true
	}
	l := &labels[selector]
	if write != 0 {
		if p[28] != 0 {
			return ^uint64(0)
		}
		if length > 64 {
			return invalid
		}
		for i := uint64(0); i < length; i++ {
			l.data[i] = p.data()[i]
		}
		l.n = length
		return 0
	}
	for i := uint64(0); i < l.n; i++ {
		p.data()[i] = l.data[i]
	}
	return l.n
}
