package main

import (
	"io"
	"os"

	idl "example.test/interop/glendaidl"
)

func main() {
	w := idl.Wire{Op: 1, Length: 12}
	if _, err := io.ReadFull(os.Stdin, w.Data[:12]); err != nil {
		panic(err)
	}
	info, ok := idl.DecodeGlendaStorageV1M2P0BlockInfoSuccess(w)
	if !ok || info.ArgResultCapacity != 1<<38 || info.ArgResultBlockSize != 4096 {
		panic("geometry decode failed")
	}
	signed := idl.GlendaUnixV1M0P0FilesOpenAtSuccess{ArgResult: -1}
	s, ok := signed.Encode()
	if !ok || s.Value != ^uint64(0) {
		panic("bad sign extension")
	}
	s.Value = (1 << 32) - 1
	if _, ok := idl.DecodeGlendaUnixV1M0P0FilesOpenAtSuccess(s); ok {
		panic("accepted noncanonical i32")
	}
	w, ok = (idl.GlendaStorageV1M2P0BlockReadRequest{
		ArgOffset: 8192,
		ArgCount:  info.ArgResultBlockSize,
	}).Encode()
	if !ok {
		panic("read encode failed")
	}
	if _, err := os.Stdout.Write(w.Data[:w.Length]); err != nil {
		panic(err)
	}
}
