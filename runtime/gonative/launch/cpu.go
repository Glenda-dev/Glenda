package launch

// The native supervisor supplies the online CPU count in GNA1. Zero
// denotes a missing or malformed value. Bound each step before continuing.
//
//go:nosplit
func gnaCPUCount(s string) int32 {
	var n int32
	for i := 0; i < len(s); i++ {
		if s[i] < '0' || s[i] > '9' {
			return 0
		}
		n = 10*n + int32(s[i]-'0')
		if n > 256 {
			return 0
		}
	}
	return n
}
