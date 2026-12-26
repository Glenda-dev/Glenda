// Linux LP64 io_uring readiness. Use the common raw ppoll, pselect6 and
// epoll_pwait ABIs so trace replay can distinguish scans and actual sleeps.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/io_uring.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/mman.h>
#include <sys/select.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "notify line %d: %s errno=%d\n", __LINE__, #c, errno); exit(1); } } while (0)

static struct io_uring_params p;
static unsigned char *sq, *cq;
static struct io_uring_sqe *sqes;
static int ring, ep;
static uint32_t queued, drained;
static const uint64_t cookie = UINT64_C(0xcdef123400000000);
static atomic_int armed;

static void *map_ring(size_t length, off_t off)
{
    void *ptr = mmap(NULL, length, PROT_READ | PROT_WRITE, MAP_SHARED, ring, off);
    CHECK(ptr != MAP_FAILED);
    return ptr;
}

static uint32_t load(unsigned char *base, uint32_t off)
{
    return __atomic_load_n((uint32_t *)(base + off), __ATOMIC_ACQUIRE);
}

static void store(unsigned char *base, uint32_t off, uint32_t n)
{
    __atomic_store_n((uint32_t *)(base + off), n, __ATOMIC_RELEASE);
}

static void queue(void)
{
    CHECK(queued - load(sq, p.sq_off.head) < 4);
    unsigned i = queued & 3;
    sqes[i] = (struct io_uring_sqe){.opcode = IORING_OP_NOP, .fd = -1, .user_data = cookie + queued};
    ((uint32_t *)(sq + p.sq_off.array))[i] = i;
    store(sq, p.sq_off.tail, ++queued);
}

static long submit(unsigned n)
{
    return syscall(SYS_io_uring_enter, ring, n, 0, 0, NULL, 0);
}

static void drain(unsigned n)
{
    CHECK(load(sq, p.sq_off.head) == drained + n);
    CHECK(load(cq, p.cq_off.tail) == drained + n);
    struct io_uring_cqe *entries = (void *)(cq + p.cq_off.cqes);
    unsigned seen = 0;
    for (unsigned i = 0; i < n; i++) {
        struct io_uring_cqe c = entries[(drained + i) & 7];
        uint64_t tag = c.user_data - cookie - drained;
        CHECK(tag < n && !(seen & (1u << tag)) && !c.res && !c.flags);
        seen |= 1u << tag;
    }
    drained += n;
    store(cq, p.cq_off.head, drained);
}

static void poll_mask(int block, short want)
{
    struct pollfd f = {.fd = ring, .events = block ? POLLIN : POLLIN | POLLOUT};
    struct timespec zero = {0};
    CHECK(syscall(SYS_ppoll, &f, 1, block ? NULL : &zero, NULL, 8) == !!want);
    CHECK(f.revents == want);
}

static void select_mask(int block, int want)
{
    fd_set r, w;
    FD_ZERO(&r);
    FD_ZERO(&w);
    FD_SET(ring, &r);
    FD_SET(ring, &w);
    struct timespec zero = {0};
    long rc = syscall(SYS_pselect6, ring + 1, &r, block ? NULL : &w, NULL, block ? NULL : &zero, NULL);
    CHECK(rc == !!(want & POLLIN) + !!(want & POLLOUT));
    CHECK(!!FD_ISSET(ring, &r) == !!(want & POLLIN));
    CHECK(block || !!FD_ISSET(ring, &w) == !!(want & POLLOUT));
}

static void event(int block, uint32_t want)
{
    struct epoll_event e = {0};
    CHECK(syscall(SYS_epoll_pwait, ep, &e, 1, block ? -1 : 0, NULL, 8) == !!want);
    CHECK(!want || (e.events == want && e.data.u64 == cookie));
}

static void level(short want)
{
    poll_mask(0, want);
    select_mask(0, want);
    event(0, want & POLLIN);
}

static void *worker(void *unused)
{
    (void)unused;
    while (!atomic_load(&armed))
        CHECK(!usleep(1000));
    // The trace must independently show a blocked syscall before this enter.
    CHECK(!usleep(20000));
    queue();
    CHECK(submit(1) == 1);
    return NULL;
}

int main(int argc, char **argv)
{
    CHECK(argc == 2 && (!strcmp(argv[1], "host") || !strcmp(argv[1], "guest")));
    struct itimerval watchdog = {.it_value = {.tv_sec = 15}};
    CHECK(!setitimer(ITIMER_REAL, &watchdog, NULL));
    ring = syscall(SYS_io_uring_setup, 4, &p);
    CHECK(ring >= 0 && p.sq_entries == 4 && p.cq_entries == 8);
    size_t slen = p.sq_off.array + 4 * sizeof(uint32_t);
    size_t clen = p.cq_off.cqes + 8 * sizeof(struct io_uring_cqe);
    size_t elen = 4 * sizeof(*sqes);
    if ((p.features & IORING_FEAT_SINGLE_MMAP) && slen < clen)
        slen = clen;
    sq = map_ring(slen, IORING_OFF_SQ_RING);
    cq = p.features & IORING_FEAT_SINGLE_MMAP ? sq : map_ring(clen, IORING_OFF_CQ_RING);
    sqes = map_ring(elen, IORING_OFF_SQES);
    int original = ring;
    ring = syscall(SYS_dup, original);
    CHECK(ring >= 0 && ring < FD_SETSIZE && ring != original && !close(original));
    ep = epoll_create1(EPOLL_CLOEXEC);
    CHECK(ep >= 0);
    struct epoll_event watch = {.events = EPOLLIN, .data.u64 = cookie};
    CHECK(!epoll_ctl(ep, EPOLL_CTL_ADD, ring, &watch));
    level(POLLOUT);
    for (unsigned i = 0; i < 4; i++)
        queue();
    level(0);
    CHECK(submit(4) == 4);
    level(POLLIN | POLLOUT);
    event(0, EPOLLIN);
    drain(4);
    level(POLLOUT);

    for (int mode = 0; mode < 3; mode++) {
        pthread_t thread;
        atomic_store(&armed, 0);
        CHECK(!pthread_create(&thread, NULL, worker, NULL));
        atomic_store(&armed, 1);
        if (!mode)
            poll_mask(1, POLLIN);
        else if (mode == 1)
            select_mask(1, POLLIN);
        else
            event(1, EPOLLIN);
        CHECK(!pthread_join(thread, NULL));
        drain(1);
    }

    watch.events |= EPOLLET;
    CHECK(!epoll_ctl(ep, EPOLL_CTL_MOD, ring, &watch));
    event(0, 0);
    for (int i = 0; i < 2; i++) {
        queue();
        CHECK(submit(1) == 1);
        event(0, EPOLLIN);
        event(0, 0);
        // No scan between draining CQ and submitting the next NOP.
        drain(1);
    }
    event(0, 0);
    CHECK(!load(sq, p.sq_off.dropped) && !load(cq, p.cq_off.overflow));
    CHECK(!munmap(sqes, elen));
    if (!strcmp(argv[1], "guest")) {
        // Glenda revokes the ring when one of its mappings is removed.
        poll_mask(0, POLLERR);
        event(0, EPOLLERR);
        CHECK(submit(0) == -1 && errno == EFAULT);
    }
    if (cq != sq)
        CHECK(!munmap(cq, clen));
    CHECK(!munmap(sq, slen) && !close(ring));
    poll_mask(0, POLLNVAL);
    event(0, 0);
    CHECK(!close(ep));
    puts("io_uring poll select epoll level edge wake close passed");
    return 0;
}
