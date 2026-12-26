// Package launch decodes the signed native application's GNA1. The same
// source is built into the Go runtime by the isolated target overlay.
// It may run before the Go heap and regular goroutines are available.
package launch

import "unsafe"

const (
	gnaMaxItems = 256
	gnaMaxBytes = 6 * 4096
)

//go:nosplit
func gna32(b []byte, i int) int {
	return int(b[i]) | int(b[i+1])<<8 | int(b[i+2])<<16 | int(b[i+3])<<24
}

//go:nosplit
func gna64(b []byte, i int) uintptr {
	return uintptr(gna32(b, i)) | uintptr(gna32(b, i+4))<<32
}

//go:nosplit
func gnaText(b []byte, at, start int) (string, bool) {
	off, n := gna32(b, at), gna32(b, at+4)
	if off < start || off >= len(b) || n < 0 || n >= len(b)-off || b[off+n] != 0 {
		return "", false
	}
	for i := off; i < off+n; i++ {
		if b[i] == 0 {
			return "", false
		}
	}
	return unsafe.String(&b[off], n), true
}

// Protocol identities follow the IDL lexer. All grants, including those
// this runtime does not use, must be well formed before any are exposed.
//
//go:nosplit
func gnaProtocol(s string) bool {
	parts := 0
	i := 0
	for i < len(s) && s[i] >= 'a' && s[i] <= 'z' {
		start := i
		i++
		for i < len(s) && (s[i] >= 'a' && s[i] <= 'z' || s[i] >= '0' && s[i] <= '9' || s[i] == '_') {
			i++
		}
		switch s[start:i] {
		case "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "bool",
			"library", "using", "as", "struct", "enum", "error", "protocol", "rights", "reserved",
			"in", "out", "borrow", "client", "grant", "bytes", "array", "cap":
			return false
		}
		if i == len(s) || s[i] != '.' {
			return false
		}
		parts++
		i++
	}
	if parts == 0 || i == len(s) || s[i] < 'A' || s[i] > 'Z' {
		return false
	}
	for i++; i < len(s) && s[i] != '@'; i++ {
		if !(s[i] >= 'a' && s[i] <= 'z' || s[i] >= 'A' && s[i] <= 'Z' || s[i] >= '0' && s[i] <= '9') {
			return false
		}
	}
	for part := 0; part < 3; part++ {
		if i >= len(s) || part > 0 && s[i] != '.' {
			return false
		}
		i++
		start := i
		var n uint64
		for i < len(s) && s[i] >= '0' && s[i] <= '9' {
			digit := uint64(s[i] - '0')
			if n > (^uint64(0)-digit)/10 {
				return false
			}
			n = n*10 + digit
			i++
		}
		if i == start || i-start > 1 && s[start] == '0' {
			return false
		}
	}
	return i == len(s)
}

//go:nosplit
func gnaName(name string) bool {
	if len(name) == 0 {
		return false
	}
	for i := 0; i < len(name); i++ {
		c := name[i]
		if !(c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c >= '0' && c <= '9' || c == '_' || c == '.' || c == '-') {
			return false
		}
	}
	return true
}

// gnaDecode uses the loader's bounded 64-bit profile. Immutable argv is
// retained for the process lifetime. Go expects each environment entry in
// a contiguous key=value string, so build those in private bootstrap RAM.
//
//go:nosplit
func gnaDecode(b []byte, vec *[gnaMaxItems + 2]uintptr, env *[gnaMaxBytes]byte) (int32, uintptr, bool) {
	if len(b) < 64 || len(b) > gnaMaxBytes || gna64(b, 0) != 0x31414e47 || gna64(b, 8) == 0 || gna64(b, 24) == 0 || gna32(b, 60) != 0 {
		return 0, 0, false
	}
	n, e, c := gna32(b, 48), gna32(b, 52), gna32(b, 56)
	if uint(n) > gnaMaxItems || uint(e) > gnaMaxItems || uint(c) > gnaMaxItems || n+e > gnaMaxItems {
		return 0, 0, false
	}
	start := 64 + n*8 + e*16 + c*24
	if start > len(b) {
		return 0, 0, false
	}
	at := 64
	for i := 0; i < n; i++ {
		if _, ok := gnaText(b, at, start); !ok {
			return 0, 0, false
		}
		vec[i] = uintptr(unsafe.Pointer(&b[gna32(b, at)]))
		at += 8
	}
	vec[n] = 0
	pos := 0
	for i := 0; i < e; i++ {
		key, ok := gnaText(b, at, start)
		value, valid := gnaText(b, at+8, start)
		if !ok || !valid || len(key) == 0 || len(key)+len(value)+2 > len(env)-pos {
			return 0, 0, false
		}
		for j := 0; j < len(key); j++ {
			if key[j] == '=' {
				return 0, 0, false
			}
		}
		for j := 0; j < i; j++ {
			old, _ := gnaText(b, 64+8*n+j*16, start)
			if old == key {
				return 0, 0, false
			}
		}
		vec[n+1+i] = uintptr(unsafe.Pointer(&env[pos]))
		pos += copy(env[pos:], key)
		env[pos] = '='
		pos++
		pos += copy(env[pos:], value)
		env[pos] = 0
		pos++
		at += 16
	}
	vec[n+1+e] = 0
	var target uintptr
	for i := 0; i < c; i++ {
		key, ok := gnaText(b, at, start)
		protocol, valid := gnaText(b, at+8, start)
		h := gna64(b, at+16)
		if !ok || !valid || !gnaName(key) || h == 0 || !gnaProtocol(protocol) {
			return 0, 0, false
		}
		for j := 0; j < i; j++ {
			old, _ := gnaText(b, 64+8*n+16*e+j*24, start)
			if old == key {
				return 0, 0, false
			}
		}
		if key == "rt.platform" {
			if protocol != "glenda.platform.Target@1.0.0" {
				return 0, 0, false
			}
			target = h
		}
		at += 24
	}
	if target == 0 {
		return 0, 0, false
	}
	return int32(n), target, true
}
