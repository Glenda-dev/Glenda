package linux

import "strings"

func (p *Plan) stack(l Launch) error {
	if len(l.Args) == 0 || len(l.Args) > stackBytes/8 || len(l.Env) > stackBytes/8 || l.ExecName == "" || l.Random == [16]byte{} {
		return ErrStack
	}
	data := make([]byte, stackBytes)
	bottom := l.StackTop - stackBytes
	cursor := len(data) - 16
	copy(data[cursor:], l.Random[:])
	random := bottom + uint64(cursor)
	push := func(s string) uint64 {
		if len(s) >= cursor || len(s) >= 32*Page || strings.IndexByte(s, 0) >= 0 {
			return 0
		}
		cursor -= len(s) + 1
		copy(data[cursor:], s)
		return bottom + uint64(cursor)
	}
	name := push(l.ExecName)
	if name == 0 {
		return ErrStack
	}
	var secure uint64
	if l.Secure {
		secure = 1
	}
	aux := [...]uint64{
		3, p.Program.PHDR, 4, 56, 5, p.Program.PHNum, 6, Page, 7, p.Loader.Base, 8, 0, 9, p.Program.Entry,
		11, uint64(l.UID), 12, uint64(l.EUID), 13, uint64(l.GID), 14, uint64(l.EGID),
		16, l.HWCap, 17, 100, 23, secure, 25, random, 26, l.HWCap2, 31, name,
		27, 28, 28, 32, // AT_RSEQ_FEATURE_SIZE, AT_RSEQ_ALIGN
		0, 0,
	}
	words := len(l.Args) + len(l.Env) + 3 + len(aux)
	if words*8 > cursor {
		return ErrStack
	}
	// Push backwards into a downward-growing stack so argv and envp
	// describe one contiguous, forward-ordered string area.
	vector := make([]uint64, len(l.Args)+len(l.Env)+3, words)
	vector[0] = uint64(len(l.Args))
	for group, values := range [][]string{l.Env, l.Args} {
		first := 1
		if group == 0 {
			first += len(l.Args) + 1
		}
		for j := len(values) - 1; j >= 0; j-- {
			address := push(values[j])
			if address == 0 {
				return ErrStack
			}
			vector[first+j] = address
		}
	}
	cursor = (cursor - words*8) &^ 15
	if cursor < 0 {
		return ErrStack
	}
	for i, value := range append(vector, aux[:]...) {
		le.PutUint64(data[cursor+8*i:], value)
	}
	p.Stack = Mapping{bottom, Read | Write, data}
	p.SP = bottom + uint64(cursor)
	return nil
}
