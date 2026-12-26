#define _GNU_SOURCE
#include <liburing.h>
#include <unistd.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(x) do { if (!(x)) { fprintf(stderr,"liburing line %d: %s errno=%d\n",__LINE__,#x, errno); exit(1); } } while (0)
static struct io_uring ring;

static void complete(struct io_uring_sqe *sqe, uint64_t cookie, int expected)
{
    struct io_uring_cqe *cqe;
    io_uring_sqe_set_data64(sqe, cookie);
    int rc = io_uring_submit_and_wait(&ring, 1);
    if (rc < 0) fprintf(stderr,"submission: %s\n",strerror(-rc));
    CHECK(rc == 1);
    CHECK(!io_uring_wait_cqe(&ring, &cqe));
    CHECK(io_uring_cqe_get_data64(cqe) == cookie && cqe->res == expected && !cqe->flags);
    io_uring_cqe_seen(&ring, cqe);
}

int main(int argc, char **argv)
{
    CHECK(argc == 2 && (!strcmp(argv[1], "host") || !strcmp(argv[1], "guest")));
    int rc = io_uring_queue_init(4, &ring, 0);
    if (rc < 0) fprintf(stderr,"queue init: %s\n",strerror(-rc));
    CHECK(!rc);
    if (!strcmp(argv[1], "guest")) {
        // An unsupported optional registration must leave ordinary I/O usable.
        char storage[32];
        struct iovec iov = {storage, sizeof(storage)};
        CHECK(io_uring_register_buffers(&ring, &iov, 1) == -ENOSYS);
    }
    for (int i = 0; i < 10; ++i) {
        struct io_uring_sqe *sqe = io_uring_get_sqe(&ring);
        CHECK(sqe);
        io_uring_prep_nop(sqe);
        complete(sqe, UINT64_C(0x200000000) + i, 0);
    }
    int fd = open("uring-lib-data", O_CREAT|O_EXCL|O_RDWR|O_CLOEXEC, 0600);
    CHECK(fd >= 0);
    char msg[] = "abcdef", buf[16] = {0};
    struct io_uring_sqe *sqe = io_uring_get_sqe(&ring);
    CHECK(sqe);
    io_uring_prep_write(sqe, fd, msg, 6, 0);
    complete(sqe, 20, 6);
    CHECK(pread(fd, buf, sizeof(buf), 0) == 6 && !memcmp(buf, msg, 6));
    memset(buf, '#', sizeof(buf));
    sqe = io_uring_get_sqe(&ring);
    CHECK(sqe);
    io_uring_prep_read(sqe, fd, buf, sizeof(buf), 3);
    complete(sqe, 21, 3);
    CHECK(!memcmp(buf, "def#", 4));
    CHECK(!close(fd) && !unlink("uring-lib-data"));
    int before = ring.ring_fd;
    io_uring_queue_exit(&ring);
    CHECK(fcntl(before, F_GETFD) == -1 && errno == EBADF);
    puts("liburing queue NOP wrap write short read close passed");
    return 0;
}
