// Measure os.File's real Linux io.Copy path, including its kernel fallback.
package main

import (
	"bytes"
	"fmt"
	"io"
	"os"
	"runtime"
	"time"
)

func check(err error) {
	if err != nil {
		panic(err)
	}
}
func main() {
	trace := len(os.Args) > 1 && os.Args[1] == "trace"
	fmt.Println("GO_RANGE_BEGIN", runtime.GOARCH)
	for id, size := range []int{4096, 262144} {
		data := make([]byte, size)
		for j := range data {
			data[j] = byte(j*47 + j/251)
		}
		check(os.WriteFile("go.in", data, 0600))
		src, err := os.Open("go.in")
		check(err)
		dst, err := os.Create("go.out")
		check(err)
		iterations := 8
		if id == 0 {
			iterations = 40
		}
		for mode := 0; mode < 2; mode++ {
			step := func() {
				_, err := src.Seek(0, 0)
				check(err)
				_, err = dst.Seek(0, 0)
				check(err)
				if mode == 0 {
					n, err := io.Copy(dst, src)
					check(err)
					if n != int64(size) {
						panic("copy length")
					}
				} else {
					n, err := dst.Write(data)
					check(err)
					if n != size {
						panic("write length")
					}
				}
			}
			step()
			if !trace {
				for round := 0; round < 5; round++ {
					start := time.Now()
					for i := 0; i < iterations; i++ {
						step()
					}
					ns := time.Since(start).Nanoseconds()
					fmt.Println("GO_RANGE", id*2+mode, round, iterations, ns)
				}
			}
			got, err := os.ReadFile("go.out")
			check(err)
			if !bytes.Equal(got, data) {
				panic("content mismatch")
			}
		}
		check(dst.Sync())
		check(dst.Close())
		check(src.Close())
		check(os.Remove("go.in"))
		check(os.Remove("go.out"))
	}
	fmt.Println("GO_RANGE_PASS")
}
