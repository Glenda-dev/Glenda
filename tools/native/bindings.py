"""Generate typed musl call sites from the frozen Unix IDLs, with no trap table."""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
# Inputs a..f are the upstream C arguments. Each output expression occupies
# one field of the named method, in its declared order.
METHODS = {
    "files": """
read read a b c
write write a b c
openat open_at a b c d 0
open open_at -100 a b c 0
stat stat_at -100 a 0 0 b 3
lstat stat_at -100 a 256 0 b 3
mkdir make_dir -100 a b
unlink unlink_at -100 a 0
rmdir unlink_at -100 a 512
dup duplicate a 0 0 0
dup2 duplicate a b 1 0
close close a
lseek seek a b c
pread64 pread a b c d
pwrite64 pwrite a b c d
readv vector_io a b c 0 0 0
writev vector_io a b c 0 0 1
sendfile transfer b c a 0 d 0 0
fcntl control a b c
ioctl device_control a b c
flock lock a b
fstat stat_at a 0 0 0 b 1
newfstatat stat_at a b d 0 c 3
statx stat_at a b c d e 4
statfs fs_stats -100 a b 0
fstatfs fs_stats a 0 b 1
fadvise64 advise a b c d
renameat rename_at a b c d 0
renameat2 rename_at a b c d e
readlinkat readlink_at a b c d
fchmodat chmod_at a b c 0 2
fchmod chmod_at a 0 b 0 1
fchownat chown_at a b c d e 3
umask mask a
utimensat times_at a b c d 3
pwritev vector_io a b c ((unsigned)d|((__UINT64_TYPE__)e<<32)) 0 3
preadv vector_io a b c ((unsigned)d|((__UINT64_TYPE__)e<<32)) 0 2
access access_at -100 a b 0
faccessat2 access_at a b c d
readlink readlink_at -100 a b c
faccessat access_at a b c 0
getdents64 entries a b c 1
getcwd cwd a b
chdir change_dir -100 a 0
mkdirat make_dir a b c
unlinkat unlink_at a b c
ftruncate truncate a 0 b 1
dup3 duplicate a b 2 c
""",
    "process": """
fork fork 0
getpid identity 0
setsid new_session
setuid set_ids 0 a -1 -1
setgid set_ids 1 a -1 -1
setgroups groups 1 a b
getgroups groups 0 a b
setpriority set_priority a b c
execve exec -100 a b c 0
tgkill signal a b c 2 0 0
gettid identity 1
getppid identity 2
getuid credential 0
geteuid credential 1
getgid credential 2
getegid credential 3
prlimit64 limit a b c d
getrlimit limit 0 a 0 b
setrlimit limit 0 a b 0
wait4 wait 0 a c b d
sched_yield yield
sched_getaffinity affinity 1 a b c
sched_setaffinity affinity 0 a b c
kill signal a 0 b 0 0 0
rt_sigaction signal_action a b c d
rt_sigprocmask signal_mask a b c d
rt_sigpending signal_pending a b
rt_sigsuspend suspend a b
uname host_info a
""",
    "clock": """
clock_gettime now a b 0 2
clock_getres now a b 0 3
gettimeofday now 0 a b 1
getrandom random a b c
nanosleep sleep 0 0 a b 0
clock_nanosleep sleep a b c d 1
setitimer interval a b c 1
""",
    "memory": """
mmap map a b c d e f
mprotect protect a b c
munmap unmap a b
mremap remap a b c d e
madvise advise a b c
""",
    "wait": """
pipe pipe a 0
pipe2 pipe a b
poll poll a b c 0 0 0
ppoll poll a b c d e 1
select select a b c d e 0 0
pselect6 select a b c d e f 1
epoll_create1 epoll_new a 0 1
epoll_ctl epoll_update a b c d
epoll_pwait epoll_wait a b c d e f 1
eventfd2 event_fd a b
futex futex a b c d e f
""",
    "socket": """
socket socket a b c
socketpair pair a b c d
bind bind a b c
connect connect a b c
listen listen a b
accept accept a b c 0
accept4 accept a b c d
getsockname address a b c 0
getpeername address a b c 1
getsockopt option a b c d e 1
setsockopt option a b c d e 0
sendto send a b c d e f
recvfrom receive a b c d e f
sendmsg message a b c 0
recvmsg message a b c 1
shutdown shutdown a b
""",
}

def generate():
    yield """#define __SYSCALL_LL_E(x) (x)
#define __SYSCALL_LL_O(x) (x)
#define IPC_64 0
#include <sys/syscall.h>
#include <errno.h>
hidden long __g_rpc(const char *,unsigned,const void *,unsigned);
hidden _Noreturn void __g_exit(int,int);
hidden long __g_brk(long);
static inline __attribute__((always_inline)) long __g_inline(long n,long a,long b,long c,long d,long e,long f){
    if (!__builtin_constant_p(n)) return -ENOSYS;
    if (n==SYS_exit_group || n==SYS_exit) __g_exit(a,n==SYS_exit_group);
    if (n==SYS_brk) return __g_brk(a);
"""
    for group, mappings in METHODS.items():
        source=(ROOT/"interfaces"/"unix"/f"{group}.idl").read_text()
        for line in mappings.strip().splitlines():
            name, method, *values=line.split()
            number, args = re.search(rf"\b(\d+) {method}\(([^)]*)\)",source).groups()
            types = [x.split()[-1] for x in args.split(",")] if args else []
            assert len(values)==len(types), line
            fields="".join(f"{dict(u64='unsigned long',i64='long',u32='unsigned',i32='int',bool='_Bool')[t]} v{i};" for i,t in enumerate(types))
            yield f"#ifdef SYS_{name}\nif(n==SYS_{name}){{"
            if fields:
                yield f"struct __attribute__((packed)) {{{fields}}} body={{{','.join(values)}}};"
            data="&body,sizeof body" if fields else "0,0"
            yield f'return __g_rpc("unix.{group}",{number},{data});}}\n#endif'
    yield 'return -ENOSYS; }'
    for i in range(7):
        params=['n']+list('abcdef'[:i])
        args=params+['0']*(6-i)
        yield 'static inline __attribute__((always_inline)) long __syscall%d(%s){return __g_inline(%s);}'%(i,','.join('long '+n for n in params),','.join(args))

if __name__ == "__main__":
    Path(sys.argv[1]).write_text("\n".join(generate())+"\n")
