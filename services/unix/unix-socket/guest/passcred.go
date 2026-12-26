package guest

const passCredentials = 12

func (s *socket) passCred() bool { return s.options[passCredentials-4] != 0 }

func (s *socket) setPassCred(enable bool) {
	if s.passCred() == enable {
		return
	}
	s.options[passCredentials-4] = 0
	if enable {
		s.options[passCredentials-4] = 1
	}
	if s.kind == 1 {
		s.index, s.count = 0, 0
		if enable && s.used != 0 {
			// Existing stream bytes have no authenticated sender metadata.
			s.packets[0].size = s.used
			s.packets[0].sender = credential{}
			s.count = 1
		}
	}
}

var nextAbstract uint64

func (s *socket) autobind() {
	// There are at most maxSockets-1 conflicting abstract names.
	const digits = "0123456789abcdef"
	for tries := 0; tries < maxSockets; tries++ {
		var address name
		address.n = 6
		nextAbstract = (nextAbstract + 1) & 0xfffff
		for i := 0; i < 5; i++ {
			address.data[5-i] = digits[(nextAbstract>>(4*i))&15]
		}
		if lookup(&address) == nil {
			s.local = address
			s.bound = true
			return
		}
	}
}
