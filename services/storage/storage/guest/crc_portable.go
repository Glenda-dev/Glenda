//go:build !glenda_crc32c

package guest

func (d volume) checksum() uint32 { return d.softwareChecksum() }
