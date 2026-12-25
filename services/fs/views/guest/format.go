package guest

func (b *buffer) text(pos uint64, s string) uint64 {
	for i := 0; i < len(s); i++ {
		b[pos] = s[i]
		pos++
	}
	return pos
}
func (b *buffer) decimal(pos, value uint64) uint64 {
	start := pos
	for {
		b[pos] = '0' + byte(value%10)
		pos++
		value /= 10
		if value == 0 {
			break
		}
	}
	for i, j := start, pos-1; i < j; i, j = i+1, j-1 {
		b[i], b[j] = b[j], b[i]
	}
	return pos
}
