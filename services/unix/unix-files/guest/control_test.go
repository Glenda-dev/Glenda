package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestControlDescriptions(t *testing.T) {
	through := logicalThrough
	defer func() { logicalThrough = through }()
	old2, old3 := tasks[2], tasks[3]
	oldobjects, oldreaders, oldrights := objects, readers, streamRights
	oldOwner := tableOwner
	defer func() {
		tasks[2], tasks[3] = old2, old3
		objects, readers, streamRights = oldobjects, oldreaders, oldrights
		tableOwner = oldOwner
	}()
	prepare := func() {
		for i := uint64(2); i <= 3; i++ {
			tableOwner[i] = 0
			tasks[i] = task{root: runRoot, cwd: runRoot}
			for fd := uint64(0); fd < 3; fd++ {
				tasks[i].install(fd, console, devConsole, 2, i)
			}
		}
	}
	prepare()
	tasks[2].install(3, socketKind, 64, 2|asyncFlag, 2)
	tasks[2].install(4, socketKind, 129, 2|closeExec, 2)
	tasks[3].files[4] = tasks[2].files[4]
	objects[tasks[2].files[4].index].refs++
	readers[1] = asyncReader{129, 64, 2, 1000, 1000, true}
	var pin runtime.Pinner
	img := [2048]uint64{0x231434e47, 4}
	pin.Pin(&img)
	defer pin.Unpin()
	p := page{2: uint64(uintptr(unsafe.Pointer(&img))), 3: 16384, 4: 4, 5: 1, 26: 1000, 28: 1000}
	img[0] = 0x131434e47
	if p.controlState() != invalid {
		t.Fatal("accepted old transfer")
	}
	img[0] = 0x231434e47
	streamRights[1].count = 1
	if p.controlState() != busy {
		t.Fatal("undelivered descriptor lost")
	}
	streamRights[1].count = 0
	if p.controlState() != 0 || img[2046] != 64 || img[2047] != 129 {
		t.Fatal("control state export")
	}
	first := 640 + 4*3 + 3
	alias := 640 + 4*4 + 3
	child := 640 + 4*(limit+4) + 3
	if img[first] == 0 || img[alias] == img[first] || img[alias] != img[child] {
		t.Fatal("broken logical alias")
	}
	prepare()
	img[2046], img[2047] = 130, 195
	p[5] = 2
	if p.controlState() != 0 || readers[3].pid != 2 || !readers[3].enabled {
		t.Fatal("async signal routing not rebound")
	}
	desc := tasks[3].files[4]
	if desc != tasks[2].files[4] || !desc.cloexec || objects[desc.index].refs != 2 || objects[desc.index].inode != 195 {
		t.Fatal("shared description split")
	}
	p[4], img[1] = 5, 5
	if p.controlState() != 0 || objects[desc.index].refs != 2 {
		t.Fatal("recreated control description")
	}
	img[child] = img[first]
	if p.controlState() != invalid {
		t.Fatal("accepted changed relation")
	}
	img[child] = img[alias]
	logicalThrough++
	if p.controlState() != invalid {
		t.Fatal("accepted lower nonzero logical high water")
	}
	logicalThrough--
	img[2] = 0
	if p.controlState() != invalid {
		t.Fatal("accepted zero generation")
	}
}

func TestLogicalOpenExhaustion(t *testing.T) {
	saved := logicalThrough
	defer func() { logicalThrough = saved }()
	logicalThrough = lastLogicalOpen - 1
	var first, second description
	if first.logicalOpen() != lastLogicalOpen || second.logicalOpen() != 0 || first.logicalOpen() != lastLogicalOpen {
		t.Fatal("logical opens wrapped or displaced")
	}
}
