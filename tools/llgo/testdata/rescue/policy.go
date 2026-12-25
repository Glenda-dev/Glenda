// Package rescue is a closed scalar policy for the signed boot diagnostic.
package rescue

// Pick chooses the smallest adequate offer, breaking ties by a rotating key.
// High 32 bits identify the CPU, pause generation and permitted work class.
// Low words hold amount and a nonzero handle (request: minimum and cursor).
// A zero result explicitly declines the request.
//
//export glenda_rescue
func Pick(request, a, b uint64) uint64 {
	domain := request >> 32
	minimum := (request >> 16) & 65535
	if domain == 0 || minimum == 0 {
		return 0
	}
	if a>>32 != domain || a&65535 == 0 || (a>>16)&65535 < minimum {
		a = 0
	}
	if b>>32 != domain || b&65535 == 0 || (b>>16)&65535 < minimum {
		return a
	}
	if a == 0 || b^(request&65535) < a^(request&65535) {
		return b
	}
	return a
}
