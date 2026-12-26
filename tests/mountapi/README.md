# Linux mount API

The C probe runs only in disposable Glenda Alpine layers when started with
`--private-glenda`. It creates a covered file under `/run/lock`, attaches
a new tmpfs through a duplicate of a detached mount fd, checks a one-page
allocation limit via ftruncate and fstatfs, remounts with a larger limit,
and verifies that the covered file reappears after unmount. A separate
unprivileged child checks permission failures. With no argument the same
program runs only the unprivileged checks on ordinary Linux.

```sh
cc -Wall -Wextra -Werror tests/mountapi/probe.c -o /tmp/glenda-mount-check
/tmp/glenda-mount-check
go test ./services/unix/unix-files/guest -run TestMountAPI
python3 tests/mountapi/guest.py --image "$image" --output "$new" x86_64 aarch64 riscv64 loongarch64
python3 tests/mountapi/replay.py --image "$image" --output "$new" x86_64 aarch64 riscv64 loongarch64
```

Use an image directory with glenda.img and boot.index, and an empty output
directory. The runner uses the signed Alpine fixture and musl probe sysroot
for each architecture. Replay rebuilds the probe, checks its digest, image
identity, serial and input boundaries, syscall sequence, exit status,
flush and shutdown. Each new mount call is also deleted or assigned an
unexpected result in independent in-memory copies to test rejection.
The disposable root and live fsck are not replayed.

The implementation supports the fixed Glenda namespace. New tmpfs mounts
can be attached at /run/lock or /tmp. Mount creation is staged until
move_mount. A detached handle permits metadata and attribute operations.
Directory traversal starts after attachment. fspick and mount_setattr use an
empty path with a mount-root fd. Root remount supports ro/rw, tmpfs accepts
a size limit under the shared grant, and devpts accepts gid 5 and modes
600/620 for new slave nodes. Recursive, cloned and id-mapped trees,
propagation, arbitrary filesystem creation and arbitrary move targets
are outside this subset.
