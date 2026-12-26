// This program uses the standard Go scheduler, collector and entropy reader.
//go:build glenda

package main

import (
	"crypto/rand"
	"os"
	"runtime"
	"time"
)

func main() {
	if len(os.Args) == 0 || os.Args[0] != "/init" {
		panic("missing GNA1 argv")
	}
	if len(os.Args) > 1 {
		if len(os.Args) != 4 || os.Args[1] != "--probe" || os.Args[2] != "" || os.Args[3] != "跨架构" || os.Getenv("GLENDA_PROBE") != "value=1" {
			panic("GNA1 snapshot")
		}
		if s, ok := os.LookupEnv("EMPTY"); !ok || s != "" {
			panic("GNA1 empty value")
		}
		println("Glenda Go GNA1 argc=4 envc=2")
	}
	start := time.Now()
	buf := make([]byte, 48)
	rand.Read(buf)
	if buf[0]|buf[1]|buf[2]|buf[3] == 0 {
		panic("entropy")
	}
	ch := make(chan int)
	for i := range 6 {
		go func() { ch <- i + 1 }()
	}
	sum := 0
	for range 6 {
		sum += <-ch
	}
	if sum != 21 {
		panic("schedule")
	}
	for range 4 {
		runtime.GC()
	}
	if !time.Now().After(start) {
		panic("clock")
	}
	println("Glenda Go runtime scheduler=6 gc=4 entropy=48 time=ok")
}
