// A successful CMP_REQUEUE is the readiness handshake. No delay or
// polling a user-space "about to sleep" flag can establish queue membership.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { pairs = 4, rounds = 32, cmp = 132, wait_mask = 137, wake_mask = 138 };
struct words {
    _Alignas(64) atomic_uint x, y, done;
};
static struct words row[pairs];
static void check(int success, int status) {
    if (!success) _exit(status);
}
static long word(atomic_uint *p, int op, unsigned value, long n, atomic_uint *q, unsigned bits) {
    return syscall(SYS_futex, p, op, value, n, q, bits);
}
static void *waiter(void *arg) {
    unsigned i = (uintptr_t)arg;
    struct words *r = &row[i];
    for (unsigned j = 0; j < rounds; ++j) {
        check(word(&r->x, wait_mask, 0x80000011 + i, 0, NULL, 1u << i) == 0, 11);
        check(atomic_load_explicit(&r->y, memory_order_acquire) == j+1, 12);
        check(atomic_fetch_add(&r->done, 1) == j, 13);
    }
    return NULL;
}
int main(void) {
    pthread_t threads[pairs];
    atomic_uint *page = mmap(NULL, 4096, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS,-1,0);
    check(page != MAP_FAILED, 1);
    check(word(page, 128, 0, 0, NULL, 0) == -1 && errno == EFAULT, 2);
    check(mprotect(page, 4096, PROT_READ | PROT_WRITE) == 0, 3);
    atomic_uint *last = page + 1023;
    atomic_store(last, 0x80000011);
    check(word(last, 128, 17, 0, NULL, 0) == -1 && errno == EAGAIN, 4);
    check(word((void *)((char *)last+1), 128, 0, 0, NULL, 0) == -1 && errno == EINVAL, 5);
    check(munmap(page,4096) == 0, 6);
    check(word(last, 128, 0, 0, NULL, 0) == -1 && errno == EFAULT, 7);
    for (uintptr_t i=0; i<pairs; ++i) {
        atomic_store(&row[i].x, 0x80000011 + i);
        check(pthread_create(&threads[i], NULL, waiter, (void *)i) == 0, 8);
    }
    for (unsigned j=0; j<rounds; ++j) {
        for (unsigned i=0; i<pairs; ++i) {
            struct words *r=&row[i];
            check(word(&r->x, cmp, 0, 1, &r->y, 17+i) == -1 && errno == EAGAIN, 14);
            for (unsigned k=0; ; ++k) {
                long n=word(&r->x, cmp, 0, 1, &r->y, 0x80000011+i);
                if (n==1) break;
                check(n==0 && k<65536 && syscall(SYS_sched_yield)==0, 15);
            }
            check(word(&r->x, wake_mask, 1, 0, NULL, 1u<<i) == 0, 16);
            check(word(&r->y, wake_mask, 1, 0, NULL, 1u<<(i+1)) == 0, 17);
            check(atomic_load(&r->done)==j, 18);
            atomic_store_explicit(&r->y, j+1, memory_order_release);
            check(word(&r->y, wake_mask, 1, 0, NULL, 1u<<i) == 1, 19);
            check(word(&r->y, wake_mask, 1, 0, NULL, 1u<<i) == 0, 20);
        }
    }
    for (unsigned i=0; i<pairs; ++i)
        check(!pthread_join(threads[i], NULL) && atomic_load(&row[i].done)==rounds, 21);
    static const char msg[]="SMP_WORD pairs=4 requeued=128 delivered=128 duplicates=0\n";
    return write(1,msg,sizeof msg-1) == sizeof msg-1 ? 0 : 22;
}
