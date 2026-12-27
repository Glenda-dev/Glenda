// A private waiter moves between two disjoint buckets. Another virtual
// address in the destination bucket must not steal it or suppress a wake.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { pairs = 4, rounds = 32, wait_private = 128, wake_private = 129, move_private = 132 };
_Alignas(4096) static atomic_uint words[1024];
static atomic_uint done[pairs];

static void check(int ok, int status) {
    if (!ok) _exit(status);
}
static long wake(atomic_uint *p) {
    return syscall(SYS_futex, p, wake_private, 1, 0, 0, 0);
}
static void *waiter(void *arg) {
    unsigned i = (uintptr_t)arg;
    for (unsigned j = 0; j < rounds; j++) {
        check(syscall(SYS_futex, words+i, wait_private, 42+i, 0, 0, 0) == 0, 22);
        check(atomic_load_explicit(&words[i+32], memory_order_acquire) == j+1, 23);
        check(atomic_fetch_add(&done[i], 1) == j, 24);
    }
    return NULL;
}

int main(void) {
    pthread_t threads[pairs];
    check(wake((void *)((char *)words+1)) == -1 && errno == EINVAL, 25);
    check(syscall(SYS_futex, words, 138, 1, 0, 0, 0) == -1 && errno == EINVAL, 26);
    for (unsigned i = 0; i < 1024; ++i) check(wake(&words[i]) == 0, 27);
    for (uintptr_t i = 0; i < pairs; ++i) {
        atomic_store(&words[i], 42+i);
        check(!pthread_create(&threads[i], NULL, waiter, (void *)i), 28);
    }
    for (unsigned j = 0; j < rounds; ++j) {
        for (unsigned i = 0; i < pairs; ++i) {
            atomic_uint *from = &words[i], *to = &words[i+32];
            for (unsigned k = 0;; ++k) {
                long result = syscall(SYS_futex, from, move_private, 0, 1, to, 42+i);
                if (result == 1) break;
                check(result == 0 && k < 65536 && syscall(SYS_sched_yield) == 0, 29);
            }
            check(wake(from) == 0, 30);
            check(wake(to+128) == 0, 31);
            check(atomic_load(&done[i]) == j, 32);
            atomic_store_explicit(to, j+1, memory_order_release);
            check(wake(to) == 1, 33);
            check(wake(to) == 0, 34);
        }
    }
    for (unsigned i = 0; i < pairs; ++i)
        check(!pthread_join(threads[i], NULL) && atomic_load(&done[i]) == rounds, 35);
    static const char msg[] = "SMP_WORD empty=1024 moved=128 collision=128 delivered=128 duplicate=0\n";
    return write(1, msg, sizeof msg - 1) == sizeof msg - 1 ? 0 : 36;
}
