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
		16, l.HWCap, 17, 100, 23, secure, 25, random, 26, l.HWCap2, 31, name, 0, 0,
	}
	words := len(l.Args) + len(l.Env) + 3 + len(aux)
	if words*8 > cursor {
		return ErrStack
	}
	vector := make([]uint64, 1, words)
	vector[0] = uint64(len(l.Args))
	for _, group := range [][]string{l.Args, l.Env} {
		for _, s := range group {
			address := push(s)
			if address == 0 {
				return ErrStack
			}
			vector = append(vector, address)
		}
		vector = append(vector, 0)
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
