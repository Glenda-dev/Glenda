# Unix socket sender credentials

```sh
python -B tests/passcred/guest.py --image "$IMAGE" x86_64 aarch64 riscv64 loongarch64
```

The runner compiles a dynamic musl probe for each architecture and injects it into a private clone of the corresponding Alpine system fixture. It uses the existing service gates and checks the guest command status, environment teardown and filesystem consistency.

The first check follows Debian agetty's socket setup. A nonblocking Unix stream socket with SO_PASSCRED connects to a missing abstract name, observes ECONNREFUSED and obtains an automatically assigned abstract name. This does not start agetty or perform login.

Further checks cover SOCK_STREAM, SOCK_DGRAM and SOCK_SEQPACKET. The receiver checks two distinct sending processes on one endpoint, MSG_PEEK, MSG_CTRUNC, explicit SCM_CREDENTIALS and a stream SCM_RIGHTS message accompanied by credentials.
