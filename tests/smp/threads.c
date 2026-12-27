// Fixed Linux load. Only the host QEMU CPU count changes across runs.
#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { workers = 8, rounds = 48, iterations = 120000 };
static _Thread_local volatile unsigned long local;
static atomic_uint ready;
static atomic_flag lock = ATOMIC_FLAG_INIT;
static unsigned long visits;
static unsigned long values[workers], tids[workers];

static unsigned long now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t))
        _exit(4);
    return 1000000000ul * t.tv_sec + t.tv_nsec;
}

static void *worker(void *argument) {
    unsigned long i = (uintptr_t)argument;
    unsigned long old, current, cookie = 0x31415900 + i;
    tids[i] = syscall(SYS_gettid);
    local = cookie;
#if defined(__x86_64__)
    if (syscall(SYS_arch_prctl, 0x1004, &old) || syscall(SYS_arch_prctl, 0x1001, &local))
        _exit(5);
#elif defined(__aarch64__)
    unsigned long old_control;
    __asm__ volatile("mrs %0, tpidr_el0; mrs %1, fpcr" : "=r"(old), "=r"(old_control));
    unsigned long control = (old_control & ~(3ul<<22)) | ((i & 3)<<22);
    __asm__ volatile("msr fpcr, %0; isb" : : "r"(control));
#elif defined(__loongarch64)
    unsigned long old_control;
    __asm__ volatile("move %0,$tp; movfcsr2gr %1,$fcsr0" : "=r"(old), "=r"(old_control));
    unsigned long control = (old_control & ~(3ul<<8)) | ((i & 3)<<8);
    __asm__ volatile("movgr2fcsr $fcsr0,%0" : : "r"(control));
#elif defined(__riscv) && __riscv_xlen == 64
    unsigned long old_round, round = i % 5;
    __asm__ volatile("mv %0,tp; fsrm %1,%2" : "=&r"(old), "=r"(old_round) : "r"(round));
#endif
    atomic_fetch_add(&ready, 1);
    // No system calls until all threads have made progress. Even a single
    // core must preempt this wait to let the other workers start.
    while (atomic_load(&ready) != workers)
        __asm__ volatile("" ::: "memory");
    double sum = (double)i;
    const double step = (double)(i + 1);
    for (int n = 0; n < rounds; ++n) {
        // Keep a different exact floating-point result live across preemption.
        unsigned long count = iterations;
#if defined(__x86_64__)
        __asm__ volatile("1: addsd %2,%0; dec %1; jnz 1b"
                         : "+x"(sum), "+r"(count) : "x"(step) : "cc");
        unsigned long gs;
        __asm__ volatile("movq %%gs:0,%0" : "=r"(gs));
        if (gs != cookie || local != cookie)
#elif defined(__aarch64__)
        __asm__ volatile("1: fadd %d0,%d0,%d2; subs %1,%1,#1; b.ne 1b"
                         : "+&w"(sum), "+r"(count) : "w"(step) : "cc");
        unsigned long observed;
        __asm__ volatile("mrs %0, tpidr_el0; mrs %1, fpcr" : "=r"(current), "=r"(observed));
        if (current != old || observed != control || local != cookie)
#elif defined(__loongarch64)
    __asm__ volatile("1: fadd.d %0,%0,%2; addi.d %1,%1,-1; bnez %1,1b"
                         : "+&f"(sum), "+r"(count) : "f"(step));
    unsigned long observed;
    __asm__ volatile("move %0,$tp; movfcsr2gr %1,$fcsr0" : "=r"(current), "=r"(observed));
    if (current != old || observed != control || local != cookie)
#elif defined(__riscv) && __riscv_xlen == 64
        __asm__ volatile("1: fadd.d %0,%0,%2; addi %1,%1,-1; bnez %1,1b"
                         : "+&f"(sum), "+r"(count) : "f"(step));
        unsigned long observed;
        __asm__ volatile("mv %0,tp; frrm %1" : "=r"(current), "=r"(observed));
        if (current != old || observed != round || local != cookie)
#else
#error Unsupported test ISA
#endif
            _exit(6);
        while (atomic_flag_test_and_set_explicit(&lock, memory_order_acquire))
            __asm__ volatile("" ::: "memory");
        ++visits;
        atomic_flag_clear_explicit(&lock, memory_order_release);
        if ((n & 15) == 15 && (sched_yield() || syscall(SYS_gettid) != tids[i]))
            _exit(7);
    }
#if defined(__x86_64__)
    if (syscall(SYS_arch_prctl, 0x1004, &current) || current != (uintptr_t)&local ||
        syscall(SYS_arch_prctl, 0x1001, old) || sum != i + step * iterations * rounds)
        _exit(8);
#elif defined(__aarch64__)
    __asm__ volatile("msr fpcr, %0; isb" : : "r"(old_control));
#elif defined(__loongarch64)
    __asm__ volatile("movgr2fcsr $fcsr0,%0" : : "r"(old_control));
#elif defined(__riscv) && __riscv_xlen == 64
    __asm__ volatile("fsrm %0" : : "r"(old_round));
#endif
#if !defined(__x86_64__)
    if (sum != i + step * iterations * rounds)
        _exit(8);
#endif
    values[i] = (unsigned long)sum;
    return NULL;
}

#if !defined(__x86_64__)
// The portable probe sysroots contain musl but no compiler runtime for
// vfprintf's binary128 support. Format only the measured unsigned words.
static char *number(char *end, unsigned long n) {
    do {
        *--end = '0' + n%10;
        n/=10;
    } while(n);
    return end;
}
static char *text(char *end, const char *start) {
    const char *p=start;
    while (*p) ++p;
    while (p>start) *--end=*--p;
    return end;
}
#endif

int main(void) {
    pthread_t threads[workers];
    unsigned long total = 0, start = now();
    for (uintptr_t i = 0; i < workers; ++i)
        if (pthread_create(&threads[i], NULL, worker, (void *)i))
            return 1;
    for (unsigned i = 0; i < workers; ++i) {
        if (pthread_join(threads[i], NULL) || !tids[i])
            return 2;
        for (unsigned j = 0; j < i; ++j)
            if (tids[j] == tids[i])
                return 3;
        total += values[i];
    }
    if (visits != workers * rounds)
        return 9;
#if defined(__x86_64__)
    printf("SMP_THREADS workers=%u visits=%lu sum=%lu elapsed_ns=%lu\n",
           workers, visits, total, now()-start);
#else
    char buf[160], *end=buf+sizeof buf;
    char *out=number(text(end,"\n"),now()-start);
    out=number(text(out," elapsed_ns="),total);
    out=number(text(out," sum="),visits);
    out=number(text(out," visits="),workers);
    out=text(out,"SMP_THREADS workers=");
    if (write(1,out,end-out)!=end-out)
        return 10;
#endif
    return 0;
}
