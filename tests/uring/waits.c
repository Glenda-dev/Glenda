// Exercise the Linux LP64 UAPI with dynamic musl and no liburing dependency.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/io_uring.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "uring line %d: %s errno=%d\n", __LINE__, #c, errno); exit(1); } } while (0)
#define FAILS(c, e) do { errno = 0; CHECK((c) == -1 && errno == (e)); } while (0)
_Static_assert(SYS_io_uring_setup == 425 && SYS_io_uring_enter == 426 && SYS_io_uring_register == 427,
               "Linux syscall numbers");
_Static_assert(sizeof(struct io_uring_params) == 120 && sizeof(struct io_uring_sqe) == 64 &&
               sizeof(struct io_uring_cqe) == 16, "Linux ring ABI");

static int ring;
static struct io_uring_params p;
static unsigned char *sq, *cq;
static struct io_uring_sqe *sqes;
static uint32_t submitted, consumed;
static const uint64_t cookie = UINT64_C(0xabcd123400000000);

static long enter(int fd, unsigned submit, unsigned min, unsigned flags)
{
    return syscall(SYS_io_uring_enter, fd, submit, min, flags, NULL, 0);
}

static void *mapping(size_t len, off_t offset)
{
    void *addr = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_SHARED, ring, offset);
    CHECK(addr != MAP_FAILED);
    return addr;
}

static uint32_t load(unsigned char *base, uint32_t off)
{
    return __atomic_load_n((uint32_t *)(base + off), __ATOMIC_ACQUIRE);
}

static void store(unsigned char *base, uint32_t off, uint32_t value)
{
    __atomic_store_n((uint32_t *)(base + off), value, __ATOMIC_RELEASE);
}

static void enqueue(unsigned opcode, int fd, void *buf, unsigned len, uint64_t offset)
{
    CHECK(submitted - load(sq, p.sq_off.head) < p.sq_entries);
    uint32_t slot = submitted & (p.sq_entries - 1);
    // A nonidentity SQ array catches implementations that ignore the index.
    uint32_t index = p.sq_entries - 1 - slot;
    sqes[index] = (struct io_uring_sqe){
        .opcode = opcode, .fd = fd, .addr = (uintptr_t)buf,
        .len = len, .off = offset, .user_data = cookie + submitted
    };
    ((uint32_t *)(sq + p.sq_off.array))[slot] = index;
    store(sq, p.sq_off.tail, ++submitted);
}

// CQEs need not arrive in submission order.
static void complete(unsigned n, const int *expected)
{
    CHECK(n <= 8 && load(sq, p.sq_off.head) == consumed + n);
    CHECK(load(cq, p.cq_off.tail) - consumed == n);
    struct io_uring_cqe *entries = (void *)(cq + p.cq_off.cqes);
    unsigned seen = 0;
    for (unsigned i = 0; i < n; ++i) {
        struct io_uring_cqe cqe = entries[(consumed + i) & (p.cq_entries - 1)];
        uint64_t id = cqe.user_data - cookie - consumed;
        CHECK(id < n && !(seen & (1u << id)));
        CHECK(cqe.res == expected[id] && cqe.flags == 0);
        seen |= 1u << id;
    }
    consumed += n;
    store(cq, p.cq_off.head, consumed);
}

#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <sys/time.h>

enum stage { WAKE, PREFIX, EMPTY };
static atomic_int armed;
static volatile sig_atomic_t caught;
static int file;
static pid_t leader;

static void handle(int sig)
{
    caught = sig;
}

static void *helper(void *arg)
{
    enum stage stage = *(enum stage *)arg;
    while (!atomic_load_explicit(&armed, memory_order_acquire))
        CHECK(!usleep(1000));
    // Let the waiter trap first. Guest replay independently requires a
    // blocked enter trace before each action. No elapsed time is asserted.
    CHECK(!usleep(20000));
    if (stage == PREFIX) {
        while (load(cq, p.cq_off.tail) == consumed)
            CHECK(!usleep(1000));
        CHECK(load(cq, p.cq_off.tail) == consumed + 1);
        CHECK(load(sq, p.sq_off.head) == consumed + 1);
        CHECK(lseek(file, 0, SEEK_CUR) == 1);
        // Leave another write ready but unsubmitted. An accidental restart
        // with submit=1 would consume it and advance the file twice.
        static char second = 'B';
        enqueue(IORING_OP_WRITE, file, &second, 1, UINT64_MAX);
    } else {
        CHECK(load(cq, p.cq_off.tail) == consumed);
        CHECK(load(sq, p.sq_off.head) == consumed);
    }
    if (stage == WAKE) {
        enqueue(IORING_OP_NOP, -1, NULL, 0, 0);
        CHECK(enter(ring, 1, 0, 0) == 1);
    } else {
        CHECK(!syscall(SYS_tgkill, leader, leader, SIGUSR1));
    }
    return NULL;
}

int main(int argc, char **argv)
{
    CHECK(argc == 2 && (!strcmp(argv[1], "host") || !strcmp(argv[1], "guest")));
    leader = getpid();
    struct sigaction sa = {.sa_handler = handle};
    CHECK(!sigemptyset(&sa.sa_mask) && !sigaction(SIGUSR1, &sa, NULL));
    struct itimerval watchdog = {.it_value = {.tv_sec = 15}};
    CHECK(!setitimer(ITIMER_REAL, &watchdog, NULL));
    ring = syscall(SYS_io_uring_setup, 4, &p);
    CHECK(ring >= 0 && !p.flags && p.sq_entries == 4 && p.cq_entries == 8);
    size_t slen = p.sq_off.array + p.sq_entries * sizeof(uint32_t);
    size_t clen = p.cq_off.cqes + p.cq_entries * sizeof(struct io_uring_cqe);
    size_t elen = p.sq_entries * sizeof(*sqes);
    if ((p.features & IORING_FEAT_SINGLE_MMAP) && slen < clen)
        slen = clen;
    sq = mapping(slen, IORING_OFF_SQ_RING);
    cq = p.features & IORING_FEAT_SINGLE_MMAP ? sq : mapping(clen, IORING_OFF_CQ_RING);
    sqes = mapping(elen, IORING_OFF_SQES);
    CHECK(load(sq, p.sq_off.ring_entries) == 4 && load(sq, p.sq_off.ring_mask) == 3);
    CHECK(load(cq, p.cq_off.ring_entries) == 8 && load(cq, p.cq_off.ring_mask) == 7);
    CHECK(load(sq, p.sq_off.tail) == 0 && load(cq, p.cq_off.head) == 0);
    file = open("uring-waits", O_CREAT | O_EXCL | O_RDWR | O_CLOEXEC, 0600);
    CHECK(file >= 0);
    char first = 'A', data[3];
    for (enum stage stage = WAKE; stage <= EMPTY; stage++) {
        if (stage == PREFIX)
            enqueue(IORING_OP_WRITE, file, &first, 1, UINT64_MAX);
        pthread_t thread;
        caught = 0;
        atomic_store(&armed, 0);
        CHECK(!pthread_create(&thread, NULL, helper, &stage));
        atomic_store_explicit(&armed, 1, memory_order_release);
        long n = enter(ring, stage == PREFIX, stage == PREFIX ? 2 : 1, IORING_ENTER_GETEVENTS);
        int error = errno;
        CHECK(caught == (stage == WAKE ? 0 : SIGUSR1));
        CHECK(!pthread_join(thread, NULL));
        if (stage == WAKE) {
            CHECK(n == 0);
            complete(1, (int[]){0});
        } else if (stage == PREFIX) {
            CHECK(n == 1);
            complete(1, (int[]){1});
            CHECK(load(sq, p.sq_off.tail) == consumed + 1);
            CHECK(lseek(file, 0, SEEK_CUR) == 1 && pread(file, data, 3, 0) == 1 && data[0] == 'A');
            CHECK(enter(ring, 1, 1, IORING_ENTER_GETEVENTS) == 1);
            complete(1, (int[]){1});
        } else {
            CHECK(n == -1 && error == EINTR);
            complete(0, NULL);
        }
    }
    CHECK(enter(ring, 0, 0, 0) == 0);
    CHECK(submitted == 3 && consumed == submitted && load(cq, p.cq_off.head) == consumed);
    CHECK(!load(sq, p.sq_off.dropped) && !load(cq, p.cq_off.overflow));
    CHECK(lseek(file, 0, SEEK_CUR) == 2 && pread(file, data, 3, 0) == 2 && !memcmp(data, "AB", 2));
    CHECK(!close(file) && !unlink("uring-waits"));
    CHECK(!munmap(sqes, elen));
    if (cq != sq)
        CHECK(!munmap(cq, clen));
    CHECK(!munmap(sq, slen) && !close(ring));
    puts("io_uring pthread wake prefix once empty EINTR passed");
    return 0;
}
