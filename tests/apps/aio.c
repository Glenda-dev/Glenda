// Exercise the raw LP64 Linux ABI, without libaio's mapped-ring fast path.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "aio line %d: %s errno=%d\n", __LINE__, #c, errno); exit(1); } } while (0)

struct iocb {
    uint64_t data;
    uint32_t key, rw_flags;
    uint16_t opcode;
    int16_t priority;
    uint32_t fd;
    void *buffer;
    uint64_t count;
    int64_t offset;
    uint64_t reserved;
    uint32_t flags, resfd;
};
struct event {
    uint64_t data;
    struct iocb *object;
    int64_t result, result2;
};
_Static_assert(sizeof(struct iocb) == 64 && sizeof(struct event) == 32, "LP64 AIO ABI");

static unsigned long ctx;
static struct iocb rd;
static struct timespec zero;
static volatile sig_atomic_t caught;

static void interrupt(int sig)
{
    caught = sig;
}

static long submit(long count, struct iocb **list)
{
    return syscall(SYS_io_submit, ctx, count, list);
}

static long get(long min, long count, struct event *events, struct timespec *timeout)
{
    return syscall(SYS_io_getevents, ctx, min, count, events, timeout);
}

static void verify(struct event *ev, struct iocb *cb, int64_t result)
{
    CHECK(ev->data == cb->data && ev->object == cb && ev->result == result && !ev->result2);
}

static void *producer(void *arg)
{
    struct iocb *cb = arg;
    usleep(20000);
    return submit(1, &cb) == 1 ? NULL : arg;
}

static void wait_ok(pid_t pid)
{
    int status;
    CHECK(pid > 0 && waitpid(pid, &status, 0) == pid && status == 0);
}

// The exec child consumes the whole Glenda pool twice, once before image
// replacement and once after. The parent checks exit released it as well.
static void fill(int guest)
{
    unsigned long ids[16] = {0};
    for (int i = 0; i < (guest ? 16 : 1); ++i)
        CHECK(!syscall(SYS_io_setup, 32, ids+i) && ids[i]);
    if (guest) {
        unsigned long extra = 0;
        CHECK(syscall(SYS_io_setup, 1, &extra) == -1 && errno == EAGAIN && !extra);
    }
    ctx = ids[0];
}

int main(int argc, char **argv)
{
    if (argc == 4 && !strcmp(argv[1], "replaced")) {
        unsigned long old = strtoul(argv[2], NULL, 10);
        CHECK(old && syscall(SYS_io_destroy, old) == -1 && errno == EINVAL);
        fill(!strcmp(argv[3], "guest"));
        return 0;
    }
    int guest = argc == 2 && !strcmp(argv[1], "guest");
    CHECK(guest || (argc == 3 && !strcmp(argv[1], "host")));
    int fd = open("aio-data", O_CREAT|O_EXCL|O_RDWR|O_CLOEXEC, 0600);
    int notify = eventfd(0, EFD_CLOEXEC|EFD_NONBLOCK);
    int ep = epoll_create1(EPOLL_CLOEXEC);
    CHECK(fd >= 0 && notify >= 0 && ep >= 0);
    struct epoll_event ready = {.events=EPOLLIN|EPOLLET, .data.fd=notify};
    CHECK(!epoll_ctl(ep, EPOLL_CTL_ADD, notify, &ready));
    CHECK(syscall(SYS_io_setup, 0, &ctx) == -1 && errno == EINVAL);
    CHECK(!syscall(SYS_io_setup, 2, &ctx) && ctx);
    CHECK(syscall(SYS_io_setup, 2, &ctx) == -1 && errno == EINVAL);
    char data[] = "Linux AIO", out[sizeof data] = {0};
    struct iocb wr = {.data=UINT64_C(0xfedcba9876543210), .opcode=1, .fd=fd,
                      .buffer=data, .count=sizeof data, .offset=7, .flags=1, .resfd=fd};
    rd = (struct iocb){.data=42, .fd=fd, .buffer=out, .count=sizeof out, .offset=7,
                        .flags=1, .resfd=notify};
    struct iocb bad = {.opcode=99,.fd=fd};
    struct iocb *list[] = {&wr, &bad, &rd};
    struct event events[2];
    CHECK(submit(1, list) == -1 && errno == EINVAL);
    wr.resfd = UINT32_MAX;
    CHECK(submit(1, list) == -1 && errno == EBADF);
    CHECK(lseek(fd, 0, SEEK_END) == 0);
    wr.resfd = notify;
    CHECK(submit(3, list) == 1);
    CHECK(submit(1, list+1) == -1 && errno == EINVAL);
    CHECK(submit(1, list+2) == 1);
    if (guest)
        CHECK(submit(1, list) == -1 && errno == EAGAIN);
    CHECK(epoll_wait(ep, &ready, 1, 1000) == 1 && ready.data.fd == notify);
    eventfd_t val;
    CHECK(!eventfd_read(notify, &val) && val == 2);
    CHECK(syscall(SYS_io_cancel, ctx, &wr, events) == -1 && errno == EINVAL);
    CHECK(get(0, 2, events, &zero) == 2);
    verify(events, &wr, sizeof data);
    verify(events+1, &rd, sizeof out);
    CHECK(!memcmp(data, out, sizeof data) && !lseek(fd, 0, SEEK_CUR));
    CHECK(get(0, 1, events, NULL) == 0);
    CHECK(get(2, 1, events, &zero) == -1 && errno == EINVAL);
    struct timespec timeout = {.tv_nsec=1000000000};
    if (guest)
        CHECK(get(1, 1, events, &timeout) == -1 && errno == EINVAL);
    timeout.tv_nsec = 10000000;
    struct timespec start, end;
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &start));
    CHECK(get(1, 1, events, &timeout) == 0);
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &end));
    CHECK((end.tv_sec-start.tv_sec)*1000000000L+end.tv_nsec-start.tv_nsec >= 10000000L);
    wr.buffer = NULL;
    CHECK(submit(1, list) == 1);
    CHECK(epoll_wait(ep, &ready, 1, 1000) == 1 && !eventfd_read(notify, &val) && val == 1);
    CHECK(get(1, 1, events, &zero) == 1);
    verify(events, &wr, -EFAULT);
    CHECK(pread(fd, out, sizeof out, 7) == sizeof out && !memcmp(data, out, sizeof data));

    pid_t pid = fork();
    if (!pid)
        _exit(syscall(SYS_io_destroy, ctx) == -1 && errno == EINVAL ? 0 : 1);
    wait_ok(pid);
    rd.flags = 0;
    CHECK(submit(1, list+2) == 1);
    pthread_t thread;
    void *status;
    CHECK(!pthread_create(&thread, NULL, producer, &rd));
    timeout = (struct timespec){.tv_sec=3};
    CHECK(get(2, 2, events, &timeout) == 2);
    CHECK(!pthread_join(thread, &status) && !status);
    verify(events, &rd, sizeof out);
    verify(events+1, &rd, sizeof out);
    // io_getevents is interruptible even when the handler sets SA_RESTART.
    // A copied prefix must survive signal delivery and must not be requeued.
    struct sigaction action = {.sa_handler=interrupt, .sa_flags=SA_RESTART};
    sigemptyset(&action.sa_mask);
    CHECK(!sigaction(SIGALRM, &action, NULL));
    for (int partial = 0; partial < 2; partial++) {
        if (partial)
            CHECK(submit(1, list+2) == 1);
        caught = 0;
        struct itimerval alarm = {.it_value={.tv_usec=100000}};
        CHECK(!setitimer(ITIMER_REAL, &alarm, NULL));
        timeout = (struct timespec){.tv_sec=3};
        long result = get(2, 2, events, &timeout);
        CHECK(caught == SIGALRM);
        if (partial) {
            CHECK(result == 1);
            verify(events, &rd, sizeof out);
        } else {
            CHECK(result == -1 && errno == EINTR);
        }
        CHECK(get(0, 2, events, &zero) == 0);
    }
    CHECK(!syscall(SYS_io_destroy, ctx));
    CHECK(syscall(SYS_io_destroy, ctx) == -1 && errno == EINVAL);
    CHECK(!close(fd) && !unlink("aio-data") && !close(notify) && !close(ep));
    pid = fork();
    if (!pid) {
        fill(guest);
        char old[32];
        snprintf(old, sizeof old, "%lu", ctx);
        if (guest)
            execl(argv[0], argv[0], "replaced", old, "guest", (char *)NULL);
        else
            execl(argv[2], argv[2], argv[0], "replaced", old, "host", (char *)NULL);
        _exit(2);
    }
    wait_ok(pid);
    fill(guest);
    puts("file AIO PREAD PWRITE RESFD wait fork thread exec exit passed");
    return 0;
}
