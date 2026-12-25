// Same Linux syscall probe on an unprivileged Linux host and Alpine guests.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) {fprintf(stderr, "sched line %d errno=%d\n", __LINE__, errno); return 1;} } while (0)
#define ERROR(x,e) CHECK((x) == -1 && errno == (e))
#define POLICY(pid) syscall(SYS_sched_getscheduler, (pid))
#define PARAM(pid,buf) syscall(SYS_sched_getparam, (pid), (buf))
#define ATTR(pid,buf,n,f) syscall(SYS_sched_getattr, (pid), (buf), (n), (f))
#define RR(pid,buf) syscall(SYS_sched_rr_get_interval, (pid), (buf))

static int glenda;
static int ready[2], release[2];

static int attributes(void) {
    unsigned char buf[4097];
    const unsigned sizes[] = {48,49,52,55,56,57,64,4096};
    for (size_t i = 0; i < sizeof sizes / sizeof sizes[0]; i++) {
        unsigned n = sizes[i];
        memset(buf, 0xff, sizeof buf);
        CHECK(ATTR(0, buf, n, 0) == 0 && buf[n] == 0xff);
        uint64_t words[7];
        memcpy(words, buf, sizeof words);
        CHECK(words[0] == (n < 56 ? n : 56) && !words[1] && !words[2]);
        CHECK(!words[4] && !words[5]);
        if (glenda) CHECK(words[3] == 10000000);
        for (unsigned j = 48; j < n; j++)
            CHECK(buf[j] == (j == 53 ? 4 : 0));
    }
    ERROR(ATTR(0, buf, 0, 0), EINVAL);
    ERROR(ATTR(0, buf, 47, 0), EINVAL);
    ERROR(ATTR(0, buf, 4097, 0), EINVAL);
    ERROR(ATTR(0, buf, 56, 1), EINVAL);
    ERROR(ATTR(-1, buf, 56, 0), EINVAL);
    ERROR(ATTR(0, NULL, 56, 0), EINVAL);
    ERROR(ATTR(0, (void *)1, 56, 0), EFAULT);
    ERROR(ATTR(INT32_MAX, NULL, 56, 0), EINVAL);
    ERROR(ATTR(INT32_MAX, (void *)1, 56, 0), ESRCH);
    return 0;
}

static int ordinary(int pid) {
    int param[2] = {-1, 83};
    long ts[3] = {-1, -1, 84};
    uint64_t attr[7];
    CHECK(ATTR(pid, attr, 56, 0) == 0 && attr[0] == 56);
    CHECK(POLICY(pid) == 0);
    CHECK(PARAM(pid, param) == 0 && param[0] == 0 && param[1] == 83);
    CHECK(RR(pid, ts) == 0 && ts[0] == 0 && ts[1] >= 0 && ts[1] < 1000000000 && ts[2] == 84);
    if (glenda) CHECK(ts[1] == 10000000);
    if (pid == 0) printf("SCHED_OTHER priority=0 interval_ns=%ld\n", ts[1]);
    return 0;
}

static int missing(int pid) {
    int param;
    struct timespec ts;
    uint64_t attr[7];
    ERROR(ATTR(pid, attr, 56, 0), ESRCH);
    ERROR(POLICY(pid), ESRCH);
    ERROR(PARAM(pid, &param), ESRCH);
    ERROR(RR(pid, &ts), ESRCH);
    return 0;
}

static void *worker(void *unused) {
    (void)unused;
    int tid = syscall(SYS_gettid);
    char c;
    if (write(ready[1], &tid, sizeof tid) != sizeof tid || read(release[0], &c, 1) != 1)
        return (void *)1;
    return NULL;
}

int main(int argc, char **argv) {
    glenda = argc == 2 && !strcmp(argv[1], "guest");
    CHECK(glenda ? geteuid() == 0 : argc == 1 && geteuid() != 0);
    CHECK(!attributes() && ordinary(0) == 0 && ordinary(getpid()) == 0);
    for (int p = -1; p <= 8; ++p) {
        if (p < 0 || p == 4 || p > 7) {
            ERROR(syscall(SYS_sched_get_priority_min, p), EINVAL);
            ERROR(syscall(SYS_sched_get_priority_max, p), EINVAL);
        } else {
            int rt = p == 1 || p == 2;
            CHECK(syscall(SYS_sched_get_priority_min, p) == (rt ? 1 : 0));
            CHECK(syscall(SYS_sched_get_priority_max, p) == (rt ? 99 : 0));
        }
    }
    ERROR(syscall(SYS_sched_get_priority_max, 0x40000000), EINVAL);
    ERROR(POLICY(-1), EINVAL);
    ERROR(PARAM(-1, (void *)1), EINVAL);
    ERROR(PARAM(0, NULL), EINVAL);
    ERROR(PARAM(INT32_MAX, NULL), EINVAL);
    ERROR(RR(-1, NULL), EINVAL);
    ERROR(RR(INT32_MAX, NULL), ESRCH);
    ERROR(RR(0, NULL), EFAULT);
    ERROR(RR(0, (void *)1), EFAULT);
    ERROR(PARAM(0, (void *)1), EFAULT);
    char *ro = mmap(NULL, 8192, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0);
    CHECK(ro != MAP_FAILED && mprotect(ro+4096, 4096, PROT_READ) == 0);
    ERROR(ATTR(0, ro+4040, 57, 0), EFAULT);
    ERROR(RR(0, ro+4088), EFAULT);
    ERROR(PARAM(0, ro+4096), EFAULT);
    CHECK(munmap(ro, 8192) == 0 && missing(INT32_MAX) == 0);
    CHECK(pipe(ready) == 0 && pipe(release) == 0);
    pthread_t thread;
    int tid;
    void *result;
    CHECK(!pthread_create(&thread, NULL, worker, NULL));
    CHECK(read(ready[0], &tid, sizeof tid) == sizeof tid && tid != getpid());
    CHECK(!ordinary(tid) && write(release[1], "x", 1) == 1);
    CHECK(!pthread_join(thread, &result) && !result);
    for (int i = 0; i < 100 && POLICY(tid) == 0; i++) usleep(1000);
    CHECK(!missing(tid));
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        char c;
        CHECK(read(release[0], &c, 1) == 1);
        if (glenda) {
            CHECK(!setuid(1234) && !missing(getppid()) && !ordinary(getpid()));
        } else {
            struct stat st;
            CHECK(!stat("/proc/1", &st) && st.st_uid != getuid() && !ordinary(1));
        }
        _exit(0);
    }
    int status;
    CHECK(!ordinary(child) && write(release[1], "x", 1) == 1);
    siginfo_t info;
    CHECK(!syscall(SYS_waitid, P_PID, child, &info, WEXITED | WNOWAIT, NULL));
    CHECK(info.si_pid == child && !ordinary(child));
    CHECK(waitpid(child, &status, 0) == child && status == 0 && !missing(child));
    if (glenda) {
        int priority = 0;
        ERROR(syscall(SYS_sched_setparam, 0, &priority), ENOSYS);
        ERROR(syscall(SYS_sched_setscheduler, 0, 0, &priority), ENOSYS);
        ERROR(syscall(SYS_sched_setattr, 0, NULL, 0), ENOSYS);
    }
    puts(glenda ? "Glenda hidden ESRCH setters ENOSYS" : "Linux visible cross-uid");
    puts("scheduler queries passed");
    return 0;
}
