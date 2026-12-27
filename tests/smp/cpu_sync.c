// Linux Persona synchronization and copyout regression for tests/smp/cpu_sync.py.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <unistd.h>

struct rseq_area {
    uint32_t start, cpu;
    uint64_t cs;
    uint32_t flags, node, cid, reserved;
} __attribute__((aligned(32)));
static atomic_uint ready, word, seen;

// Linux MEMBARRIER_CMD_PRIVATE_EXPEDITED and REGISTER_PRIVATE_EXPEDITED.
static long mb(int op) { return syscall(SYS_membarrier, op, 0, 0); }

// Linux FUTEX_WAIT and FUTEX_WAKE on a naturally aligned private word.
static long fx(int op, unsigned v) { return syscall(SYS_futex, &word, op | 128, v, 0, 0, 0); }
static void *reader(void *arg) {
    volatile struct rseq_area a = {0};
    if (syscall(SYS_rseq, &a, sizeof(a), 0, 0x53053053))
        _exit(21);
    for (unsigned i = 0; i < 12; i++) {
        unsigned cpu = ~0U, node = ~0U;
        if (syscall(SYS_getcpu, &cpu, &node, NULL) || cpu >= 32 || node)
            _exit(22);
        atomic_fetch_or(&seen, 1u << cpu);
        unsigned start = a.start;
        if (start >= 32 || a.node)
            _exit(23);
        if (a.cpu != start || a.cid != start || cpu != start) {
            // A preemption between observations may change the current CPU.
            int matched = 0;
            for (unsigned n = 0; n < 8 && !matched; n++) {
                if (syscall(SYS_getcpu, &cpu, &node, NULL) || node)
                    _exit(24);
                matched = cpu == a.start && cpu == a.cpu && cpu == a.cid;
            }
            if (!matched)
                _exit(24);
        }
        if (mb(8))
            _exit(25);
        sched_yield();
    }
    if (syscall(SYS_rseq, &a, sizeof(a), 1, 0x53053053) || a.cpu != UINT32_MAX)
        _exit(26);
    if (fx(0, 1) != -1 || errno != EAGAIN)
        _exit(27);
    atomic_fetch_add(&ready, 1);
    if (fx(0, 0))
        _exit(28);
    return arg;
}
// Touch both mapped pages before changing their permissions. Calls fitting a
// private page are eligible for the local path. A straddling output must
// take the checked service path and preserve the same ABI.
static int bounds(void) {
    unsigned char *m = mmap(NULL, 12288, 3, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (m == MAP_FAILED)
        return 31;
    memset(m, 0xa5, 12288);
    unsigned off[] = {0, 1, 2, 3, 4, 5, 6, 7, 4080, 4081, 4088, 4092, 4093, 4094, 4095, 4096};
    uint64_t last = 0;
    for (unsigned i = 0; i < sizeof(off) / sizeof(off[0]); i++) {
        unsigned char *out = m + off[i];
        memset(out, 0xa5, 32);
        if (syscall(SYS_getcpu, out, out + 4, NULL))
            return 32;
        uint32_t ids[2];
        memcpy(ids, out, 8);
        if (ids[0] >= 32 || ids[1] != 0 || out[8] != 0xa5)
            return 33;
        if (syscall(SYS_getcpu, out, out, NULL))
            return 34;
        memcpy(ids, out, 8);
        if (ids[0] || ids[1])
            return 35;
        if (syscall(SYS_clock_gettime, 1, out))
            return 36;
        uint64_t stamp[2];
        memcpy(stamp, out, 16);
        uint64_t now = stamp[0] * 1000000000 + stamp[1];
        if (stamp[1] >= 1000000000 || last > now || out[16] != 0xa5)
            return 37;
        last = now;
    }
    if (syscall(SYS_getcpu, NULL, NULL, NULL))
        return 38;
    for (int prot = 1; prot >= 0; --prot) {
        if (mprotect(m + 4096, 4096, prot))
            return 39;
        for (int j = -1; j < 2; j++) {
            unsigned char *out = m + 4096 + j;
            if (syscall(SYS_getcpu, out, NULL, NULL) != -1 || errno != EFAULT)
                return 40;
            if (syscall(SYS_getcpu, m, out, NULL) != -1 || errno != EFAULT)
                return 41;
            if (syscall(SYS_clock_gettime, 1, out) != -1 || errno != EFAULT)
                return 42;
        }
    }
    if (munmap(m, 12288))
        return 43;
    if (syscall(SYS_clock_gettime, 1, m) != -1 || errno != EFAULT)
        return 44;
    if (syscall(SYS_getcpu, m, NULL, NULL) != -1 || errno != EFAULT)
        return 45;
    if (write(1, "bounds ok\n", 10) != 10)
        return 46;
    return 0;
}

// The process installs a private Linux seccomp policy that returns EBUSY
// from getpid after TSYNC. The other thread must see the policy as soon
// as it observes publication even if it held an earlier local grant.
static atomic_uint polling, installed;
static void *poller(void *p) {
    if (syscall(SYS_getpid) <= 0)
        _exit(51);
    atomic_store(&polling, 1);
    while (!atomic_load(&installed))
        syscall(SYS_getpid);
    for (unsigned i = 0; i < 8; i++)
        if (syscall(SYS_getpid) != -1 || errno != EBUSY)
            _exit(52);
    return p;
}
static int sync_filter(void) {
    struct insn {
        uint16_t code;
        uint8_t jt, jf;
        uint32_t value;
    } program[] = {
        {0x20, 0, 0, 0}, // load syscall number
        {0x15, 0, 1, SYS_getpid},
        {0x06, 0, 0, 0x50000 | EBUSY},
        {0x06, 0, 0, 0x7fff0000},
    };
    struct {
        uint16_t len;
        struct insn *insns;
    } filter = {4, program};
    pthread_t thread;
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) || pthread_create(&thread, NULL, poller, NULL))
        return 53;
    while (!atomic_load(&polling))
        sched_yield();
    if (syscall(SYS_seccomp, 1, 1, &filter))
        return 54;
    atomic_store(&installed, 1);
    if (syscall(SYS_getpid) != -1 || errno != EBUSY || pthread_join(thread, NULL))
        return 55;
    if (write(1, "tsync ok\n", 9) != 9)
        return 56;
    return 0;
}

int main() {
    int rc = bounds();
    if (rc)
        return rc;
    pthread_t t[2];
    if ((mb(0) & 24) != 24 || mb(8) != -1 || errno != EPERM || mb(16) || mb(8))
        return 11;
    for (unsigned i = 0; i < 2; i++)
        if (pthread_create(&t[i], NULL, reader, (void *)(uintptr_t)(i + 1)))
            return 12;
    while (atomic_load(&ready) != 2)
        sched_yield();
    for (unsigned n = 0; n < 2;) {
        long r = fx(1, 1);
        if (r < 0 || r > 1)
            return 13;
        n += r;
        sched_yield();
    }
    for (unsigned i = 0; i < 2; i++) {
        void *v;
        if (pthread_join(t[i], &v) || (uintptr_t)v != i + 1)
            return 14;
    }
    if (fx(1, 1) != 0)
        return 15;
    rc = sync_filter();
    if (rc)
        return rc;
    char msg[] = "sync ok CPUs 00000000\n";
    for (unsigned i = 0; i < 8; i++)
        msg[20 - i] = "0123456789abcdef"[(seen >> (i * 4)) & 15];
    return write(1, msg, sizeof(msg) - 1) == sizeof(msg) - 1 ? 0 : 16;
}
