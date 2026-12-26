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

static void one(unsigned opcode, int fd, void *buf, unsigned len, uint64_t offset, int expected)
{
    enqueue(opcode, fd, buf, len, offset);
    CHECK(enter(ring, 1, 1, IORING_ENTER_GETEVENTS) == 1);
    complete(1, &expected);
}

int main(int argc, char **argv)
{
    int guest = argc == 2 && !strcmp(argv[1], "guest");
    CHECK(guest || (argc == 2 && !strcmp(argv[1], "host")));
    struct io_uring_params bad = {.flags = 1u << 31};
    FAILS(syscall(SYS_io_uring_setup, 0, &p), EINVAL);
    FAILS(syscall(SYS_io_uring_setup, 4, &bad), EINVAL);
    FAILS(syscall(SYS_io_uring_setup, 4, NULL), EFAULT);
    ring = syscall(SYS_io_uring_setup, 4, &p);
    CHECK(ring >= 0 && !p.flags && p.sq_entries == 4 && p.cq_entries == 8);
    FAILS(enter(-1, 0, 0, 0), EBADF);
    FAILS(enter(ring, 0, 0, 1u << 31), EINVAL);
    if (guest)
        FAILS(syscall(SYS_io_uring_register, ring, IORING_UNREGISTER_BUFFERS, NULL, 0), ENOSYS);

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
    CHECK(enter(ring, 0, 0, 0) == 0);
    for (int round = 0; round < 5; ++round) {
        for (int i = 0; i < 4; ++i)
            enqueue(IORING_OP_NOP, -1, NULL, 0, 0);
        CHECK(enter(ring, 4, 0, 0) == 4);
        CHECK(enter(ring, 0, 4, IORING_ENTER_GETEVENTS) == 0);
        complete(4, (int[]){0, 0, 0, 0});
    }

    int fd = open("uring-data", O_CREAT | O_EXCL | O_RDWR | O_CLOEXEC, 0600);
    CHECK(fd >= 0);
    char data[] = "0123456789", buf[16] = {0};
    one(IORING_OP_WRITE, fd, data, 10, 0, 10);
    CHECK(pread(fd, buf, sizeof(buf), 0) == 10 && !memcmp(buf, data, 10));
    memset(buf, '#', sizeof(buf));
    one(IORING_OP_READ, fd, buf, sizeof(buf), 7, 3);
    CHECK(!memcmp(buf, "789#", 4));
    one(IORING_OP_READ, fd, buf, sizeof(buf), 10, 0);
    CHECK(lseek(fd, 0, SEEK_CUR) == 0);
    one(IORING_OP_READ, -1, buf, 1, 0, -EBADF);
    enqueue(IORING_OP_NOP, -1, NULL, 0, 0);
    enqueue(IORING_OP_FSYNC, fd, NULL, 0, 0);
    CHECK(enter(ring, 2, 2, IORING_ENTER_GETEVENTS) == 2);
    complete(2, (int[]){0, guest ? -EOPNOTSUPP : 0});
    one(IORING_OP_NOP, -1, NULL, 0, 0, 0);
    if (guest) {
        // Glenda limits consumption to the free CQ capacity. Linux may
        // buffer overflow completions internally instead.
        for (int batch = 4; batch >= 3; --batch) {
            for (int i = 0; i < batch; ++i)
                enqueue(IORING_OP_NOP, -1, NULL, 0, 0);
            CHECK(enter(ring, batch, 0, 0) == batch);
        }
        enqueue(IORING_OP_NOP, -1, NULL, 0, 0);
        enqueue(IORING_OP_NOP, -1, NULL, 0, 0);
        CHECK(enter(ring, 2, 0, 0) == 1);
        CHECK(load(sq, p.sq_off.head) == submitted - 1);
        FAILS(enter(ring, 1, 0, 0), EBUSY);
        complete(8, (int[8]){0});
        CHECK(enter(ring, 1, 1, IORING_ENTER_GETEVENTS) == 1);
        complete(1, (int[]){0});
    }
    CHECK(!load(sq, p.sq_off.dropped) && !load(cq, p.cq_off.overflow));
    CHECK(!close(fd) && !unlink("uring-data"));
    int alias = dup(ring);
    CHECK(alias >= 0 && alias != ring && !close(ring));
    FAILS(enter(ring, 0, 0, 0), EBADF);
    ring = alias;
    one(IORING_OP_NOP, -1, NULL, 0, 0, 0);
    CHECK(!munmap(sqes, elen));
    if (cq != sq)
        CHECK(!munmap(cq, clen));
    CHECK(!munmap(sq, slen) && !close(ring));
    FAILS(enter(ring, 0, 0, 0), EBADF);
    puts("io_uring NOP wrap file short EOF errors close passed");
    return 0;
}
