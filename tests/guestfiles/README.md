# Native filesystem service checks

Run from the repository root with target/alpine/{riscv64,aarch64,x86_64}/base.ext4 available.
The tests use private in-memory copies of the Alpine images. The recovery
test creates a fresh filesystem with mke2fs, persists only dirty blocks,
reopens it, and runs e2fsck in read-only mode.

```sh
go test ./tests/guestvfs ./tests/guestfiles ./tests/guestext4
GLENDA_REQUIRE_ALPINE=1 GLENDA_TEST_ARCHES="riscv64 aarch64 x86_64" go test -tags glendaguest ./tests/guestfiles
go test ./tests/guestfiles -run '^$' -bench BenchmarkServices -benchtime=200ms -count=3 -benchmem -cpu=1
```

The default suite exercises file descriptions, permissions, the UART line
discipline, pipes, advisory locks and namespace lookups. The tagged suite
starts at the Linux register ABI. The host gateway supplies checked user
memory copies and calls the file, VFS and ext4 entries synchronously. It
covers ABI-specific register and metadata layouts, xattrs, links, explicit
copy_file_range offsets, replacement, last-close reclamation,
a non-recursive root bind and the isolation of the live tmpfs.

See [service benchmark results](../../docs/implementation/service-bench.md) for timing boundaries, environment and measurements.
