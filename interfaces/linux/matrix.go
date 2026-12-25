// Package linuxabi supplies the versioned, read-only syscall policy input.
package linuxabi

import _ "embed"

//go:embed syscalls.tsv
var matrix string

// Matrix returns the frozen TSV including the architecture and policy header.
func Matrix() string { return matrix }
