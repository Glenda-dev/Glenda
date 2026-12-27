#!/usr/bin/env bash
# Link a test-only adapter symbol into copies of the migratable libc.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tools="$here/../../tools/native"
web=$(realpath "${1:?build-web.sh output directory}")
stage=${2:?new staging directory}
flags=()
case ${3:-} in
    "") ;;
    --shared-words) flags+=(-DGLENDA_TEST_SHARED) ;;
    --masks) flags+=(-DGLENDA_TEST_PENDING -DGLENDA_TEST_MASKS) ;;
    --take) flags+=(-DGLENDA_TEST_TAKE) ;;
    --conditions) flags+=(-DGLENDA_TEST_CONDITIONS) ;;
    --signals) flags+=(-DGLENDA_TEST_SIGNALS) ;;
    --prefix) flags+=(-DGLENDA_TEST_PREFIX) ;;
    --pipe-claim) flags+=(-DGLENDA_TEST_MAPS) ;;
    --pipe) flags+=(-DGLENDA_TEST_PIPE) ;;
    --claim) flags+=(-DGLENDA_TEST_PIPE -DGLENDA_TEST_CLAIM) ;;
    --maps) flags+=(-DGLENDA_TEST_PIPE -DGLENDA_TEST_CLAIM -DGLENDA_TEST_MAPS) ;;
    --reuse) flags+=(-DGLENDA_TEST_PIPE -DGLENDA_TEST_CLAIM -DGLENDA_TEST_MAPS -DGLENDA_TEST_REUSE) ;;
    --select) flags+=(-DGLENDA_TEST_PIPE -DGLENDA_TEST_CLAIM -DGLENDA_TEST_MAPS -DGLENDA_TEST_REUSE -DGLENDA_TEST_SELECT) ;;
    --levels) flags+=(-DGLENDA_TEST_PIPE -DGLENDA_TEST_CLAIM -DGLENDA_TEST_MAPS -DGLENDA_TEST_REUSE -DGLENDA_TEST_SELECT -DGLENDA_TEST_LEVELS) ;;
    --mixed) flags+=(-DGLENDA_TEST_PIPE -DGLENDA_TEST_CLAIM -DGLENDA_TEST_MAPS -DGLENDA_TEST_REUSE -DGLENDA_TEST_SELECT -DGLENDA_TEST_LEVELS -DGLENDA_TEST_MIXED) ;;
    --mixed-pending|--messages) flags+=(-DGLENDA_TEST_PIPE -DGLENDA_TEST_PENDING -DGLENDA_TEST_MAPS -DGLENDA_TEST_REUSE -DGLENDA_TEST_SELECT -DGLENDA_TEST_LEVELS -DGLENDA_TEST_MIXED) ;;
    *) echo "expected --shared-words, --masks, --take, --signals, --conditions, --prefix, --pipe, --pipe-claim, --claim, --maps, --reuse, --select, --levels, --mixed, --mixed-pending or --messages" >&2; exit 2 ;;
esac
if [[ ${3:-} == --messages ]]; then flags+=(-DGLENDA_TEST_MESSAGES); fi
mkdir -- "$stage"
cp -a "$web/sendfile-off/." "$stage/"
tmp=$(mktemp -d)
trap 'rm -r -- "$tmp"' EXIT
for isa in riscv64 x86_64 aarch64 loongarch64; do
    sdk=$tmp/$isa
    mkdir "$sdk"
    cp -a "$web/fat-$isa"/{musl,sysroot,libbridge.a,invoke.o,safepoint.o} "$sdk/"
    cat "$here/port-cuts.h" >>"$sdk/musl/src/env/glenda.c"
    if [[ ${3:-} == --shared-words ]]; then
        python3 - "$sdk/musl/src/env/movable.h" <<'PYTHON'
from pathlib import Path
import sys
adapter = Path(sys.argv[1])
src = adapter.read_text()
marker = "  // The registration belongs to the original logical thread."
if src.count(marker) != 1:
    raise ValueError(adapter)
adapter.write_text("static U word_probe;\nstatic unsigned word_submitted;\n" + src.replace(marker, """  if (method == 7 && registration == 1 &&
      field64(args) == __atomic_load_n(&word_probe, __ATOMIC_ACQUIRE))
    __atomic_store_n(&word_submitted, 1, __ATOMIC_RELEASE);
""" + marker))
PYTHON
        cat "$here/shared-word-adapter.h" >>"$sdk/musl/src/env/glenda.c"
    elif [[ ${3:-} == --take ]]; then
        cat "$here/take.h" >>"$sdk/musl/src/env/glenda.c"
    elif [[ ${3:-} == --conditions ]]; then
        python3 - "$sdk/musl/src" <<'PYTHON'
from pathlib import Path
import sys
root = Path(sys.argv[1])
cond = root/"thread/pthread_cond_timedwait.c"
src = cond.read_text()
if src.count("relock:") != 1:
    raise ValueError(cond)
cond.write_text(src.replace("relock:", """relock:
    {
        hidden void glenda_before_relock(int);
        glenda_before_relock(e);
    }"""))
adapter = root/"env/movable.h"
src = adapter.read_text()
marker = "  return error ? -(long)error : result;"
if src.count(marker) != 1:
    raise ValueError(adapter)
adapter.write_text("""
static unsigned observed;
unsigned glenda_condition_state(void) {
  return __atomic_load_n(&observed, __ATOMIC_ACQUIRE);
}
hidden void glenda_before_relock(int e) {
  unsigned bit = e == ECANCELED ? 1 : e == ETIMEDOUT ? 2 : e == 0 ? 4 : 0;
  __atomic_fetch_or(&observed, bit, __ATOMIC_RELEASE);
}
""" + src.replace(marker, """  if (method == 7 && registration == 3) {
    if (field32(args + 8) != (3|128) || error || result != 1 || (__atomic_fetch_or(&observed, 8, __ATOMIC_RELEASE) & 8))
      __builtin_trap();
  }
""" + marker))
PYTHON
    elif [[ ${3:-} == --signals ]]; then
        cp "$here/signal-replay.h" "$sdk/musl/src/env/"
        python3 - "$sdk/musl/src/env/glenda.c" <<'PYTHON'
from pathlib import Path
import sys
p = Path(sys.argv[1])
source = p.read_text()
call = 'return __g_request(proxy, rx, method, (U)buf, n + start, result, size);'
if source.count(call) != 1 or source.count('static long send(') != 1:
    raise ValueError("unexpected Signals adapter")
source = source.replace('static long send(', '#include "signal-replay.h"\nstatic long send(')
source = source.replace(call, 'return observe_take(proxy, rx, method, buf, n + start, result, size);')
p.write_text(source + """
int glenda_signal_checkpoint(void) {
  pthread_t td = __pthread_self();
  const volatile U *b = td->g_binding;
  return b[2] != 2 || b[3] != 1 || __g_checkpoint((U)b, td->g_tid) || b[3] != 1;
}
""")
PYTHON
    elif [[ ${3:-} == --pipe-claim || ${3:-} == --prefix ]]; then
        cp "$here/pipe-claim.h" "$sdk/musl/src/env/"
        if [[ $3 == --prefix ]]; then
            cp "$here/prefix-write.h" "$sdk/musl/src/unistd/"
            cp "$here/prefix-peek.h" "$sdk/musl/src/network/"
        fi
        python3 - "$sdk/musl/src" "$3" <<'PYTHON'
from pathlib import Path
import sys
prefix = sys.argv[2] == "--prefix"
hook = ("hidden void glenda_prefix_write(int);\n    glenda_prefix_write(fd);" if prefix
        else "hidden void glenda_test_pipe(void);\n    glenda_test_pipe();")
for file, marker, before in [
    ("env/movable.h", "static long movable_wait(", '#include "pipe-claim.h"\n'),
    ("env/movable.h", "    pipe_deliver(vectors,", "    pipe_saved(take, event, area);\n"),
    ("network/recvfrom.c", "    int ep = epoll_create1", f"    {hook}\n"),
]:
    p = Path(sys.argv[1]) / file
    source = p.read_text()
    if source.count(marker) != 1:
        raise ValueError(file)
    p.write_text(source.replace(marker, before + marker))
if prefix:
    for file, old, new in [
        ("unistd/write.c", "ssize_t write(", '#include "prefix-write.h"\nssize_t write('),
        ("unistd/write.c", "return syscall_cp(SYS_write, fd, buf, count);",
         "ssize_t n = syscall_cp(SYS_write, fd, buf, count);\n    prefix_stop(fd, count, n);\n    return n;"),
        ("network/recvfrom.c", "ssize_t recvfrom(", '#include "prefix-peek.h"\nssize_t recvfrom('),
        ("network/recvfrom.c", "    if (!(flags & MSG_WAITALL)", "    if (flags == MSG_PEEK && !addr) return prefix_peek(fd, buf, len);\n    if (!(flags & MSG_WAITALL)"),
    ]:
        p = Path(sys.argv[1]) / file
        source = p.read_text()
        if source.count(old) != 1:
            raise ValueError(file)
        p.write_text(source.replace(old, new))
PYTHON
    elif [[ ${3:-} == --mixed-pending || ${3:-} == --messages || ${3:-} == --masks ]]; then
        if [[ $3 == --masks ]]; then
            python3 "$here/mask_probe.py" "$sdk/musl/src/env/movable.h"
        fi
        python3 - "$sdk/musl/src/network/recvfrom.c" "$3" <<'PYTHON'
from pathlib import Path
import sys
p = Path(sys.argv[1])
src = p.read_text()
anchor = "    int ep = epoll_create1"
if src.count(anchor) != 1 or src.count("static int wait_input(") != 1:
    raise ValueError(p)
src = src.replace("static int wait_input(", """
static int mixed_control;
void glenda_arm_pending(int fd) { mixed_control = fd; }
static int wait_input(""")
adapter = """
    if (mixed_control) {
        struct pollfd v[2] = {{fd, POLLIN, 0}, {mixed_control, POLLIN, 0}};
        int rc = poll(v, 2, -1);
        if (rc != 1 || !(v[0].revents & (POLLIN | POLLHUP)) || v[0].revents & ~(POLLIN | POLLHUP) || v[1].revents) __builtin_trap();
        return rc;
    }
"""
if sys.argv[2] == "--masks":
    src = "#define _GNU_SOURCE\n#include <signal.h>\n"+src
    adapter = adapter.replace("int rc = poll(v, 2, -1);", """
        sigset_t temporary;
        sigemptyset(&temporary);
        sigaddset(&temporary, SIGURG);
        int rc = ppoll(v, 2, 0, &temporary);""")
p.write_text(src.replace(anchor, adapter + anchor))
PYTHON
    elif [[ ${3:-} == --claim || ${3:-} == --maps || ${3:-} == --reuse || ${3:-} == --select || ${3:-} == --levels || ${3:-} == --mixed ]]; then
        cp "$here/claim.h" "$sdk/musl/src/env/"
        if [[ ${3:-} == --reuse || ${3:-} == --select || ${3:-} == --levels || ${3:-} == --mixed ]]; then
            cp "$here/stdio-cut.h" "$sdk/musl/src/env/"
        fi
        python3 - "$sdk/musl/src" "${3:-}" <<'PYTHON'
from pathlib import Path
import sys
root = Path(sys.argv[1])
patches = [
    ("env/movable.h", "static long movable_wait(", '#include "claim.h"\n'),
    ("env/movable.h", "  U ack[] = {port, event[0]};", "  if (output) save_batch((unsigned)(req[6] >> 32), output, take, event, area);\n"),
    ("network/recvfrom.c", "    int ep = epoll_create1", "    hidden void glenda_test_claim(int);\n    glenda_test_claim(fd);\n"),
]
if sys.argv[2] in ("--reuse", "--select", "--levels", "--mixed"):
    patches.extend([
        ("env/claim.h", "static void save_batch(", '#include "stdio-cut.h"\n'),
        ("env/claim.h", "  while (binding[3] == 1)", "  consume_stdio();\n"),
        ("stdio/__stdio_read.c", "\tif (cnt <= 0)", """
    hidden void glenda_test_stdio(FILE *, unsigned char *, unsigned char *, long);
    glenda_test_stdio(f, buf, f->buf, cnt);
"""),
    ])
for file, marker, extra in patches:
    p = root / file
    source = p.read_text()
    if source.count(marker) != 1:
        raise ValueError(file)
    p.write_text(source.replace(marker, extra + marker))
PYTHON
    fi
    make -C "$sdk/musl" -j2 lib/libc.so >/dev/null
    cp "$sdk/musl/lib/libc.so" "$sdk/sysroot/lib/"
    GLENDA_MIGRATABLE=on GLENDA_SYSROOT="$sdk/sysroot" "$tools/cc" \
        -DGLENDA_TEST_PORT "${flags[@]}" "$here/libc-move.c" -o "$stage/$isa/init"
    llvm-strip --strip-unneeded -o "$stage/$isa/lib/ld-glenda.so.1" "$sdk/sysroot/lib/libc.so"
done
