//go:build glenda

package platform

import "unsafe"

// LinuxContext is an opaque, single-use scheduler message. It carries no
// service handles, kernel mappings, or local stop credentials.
type LinuxContext [1408]byte

func LinuxStart() error {
	_, err := invoke(0x230, 0, 0, 0, 0)
	return err
}
func LinuxStep(packet *LinuxContext, input bool) (uintptr, error) {
	var present uintptr
	if input {
		present = 1
	}
	return invoke(0x231, uintptr(unsafe.Pointer(packet)), uintptr(len(packet)), present, 0)
}
func LinuxStop() error {
	_, err := invoke(0x232, 0, 0, 0, 0)
	return err
}
