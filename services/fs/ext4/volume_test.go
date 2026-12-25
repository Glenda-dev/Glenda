package ext4

import (
	"encoding/binary"
	"errors"
	"testing"
)

func TestProfileRequiresCleanSupportedVolume(t *testing.T) {
	var sb [1024]byte
	le := binary.LittleEndian
	for offset, n := range map[int]uint16{56: 0xef53, 58: 1, 88: 256, 254: 64} {
		le.PutUint16(sb[offset:], n)
	}
	for offset, n := range map[int]uint32{4: 65536, 24: 2, 92: 0x3c, 96: 0x2c2, 100: 0x46b, 224: 8} {
		le.PutUint32(sb[offset:], n)
	}
	const size = 256 << 20
	if err := checkProfile(sb[:], size); err != nil {
		t.Fatal(err)
	}
	for _, test := range []struct {
		offset int
		bits   uint32
		want   error
	}{
		{58, 2, ErrRecovery},
		{96, 4, ErrRecovery},
		{232, 12, ErrRecovery},
		{96, 1 << 31, errors.ErrUnsupported},
		{100, 1 << 31, errors.ErrUnsupported},
	} {
		modified := sb
		le.PutUint32(modified[test.offset:], le.Uint32(sb[test.offset:])|test.bits)
		if got := checkProfile(modified[:], size); !errors.Is(got, test.want) {
			t.Errorf("offset %d: %v", test.offset, got)
		}
	}
}
