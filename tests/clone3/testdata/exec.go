package main

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
	"runtime"
	"syscall"
)

func main() {
	runtime.GOMAXPROCS(2)
	for i := 0; i < 3; i++ {
		b, e := exec.Command("/bin/echo", "child").Output()
		if e != nil || string(b) != "child\n" {
			fmt.Println("GO_FAIL", e)
			os.Exit(1)
		}
		e = exec.Command("/absent-clone3").Run()
		if !errors.Is(e, syscall.ENOENT) {
			fmt.Println("GO_BAD_ERRNO", e)
			os.Exit(2)
		}
	}
	fmt.Println("GO_EXEC_PASS")
}
