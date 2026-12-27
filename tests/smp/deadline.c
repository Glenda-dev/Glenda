#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <string.h>
#include <sys/time.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

static volatile sig_atomic_t seen;
static void caught(int sig) { seen = sig; }
static void check(int ok, int status) {
    if (!ok) _exit(status);
}
static uint64_t now(void) {
    struct timespec t;
    check(clock_gettime(CLOCK_MONOTONIC, &t) == 0, 10);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
static void emit(char mode, uint64_t ns) {
    char out[40] = "DEADLINE x ";
    out[9] = mode;
    unsigned len = 11, n = 0;
    char digits[24];
    do {
        digits[n++] = '0' + ns % 10;
        ns /= 10;
    } while (ns);
    while (n) out[len++] = digits[--n];
    out[len++] = '\n';
    check(write(1, out, len) == len, 11);
}

static uint64_t nap(long ns, int sig) {
    const struct timespec duration = {.tv_nsec = ns};
    struct timespec left = {0};
    uint64_t begin = now();
    int rc = nanosleep(&duration, &left);
    int err = errno;
    uint64_t elapsed = now() - begin;
    if (sig) {
        check(rc == -1 && err == EINTR && seen == sig, 12);
        check(left.tv_sec == 0 && left.tv_nsec > 0 && left.tv_nsec <= ns, 13);
    } else {
        check(rc == 0 && elapsed >= (uint64_t)ns, 14);
    }
    return elapsed;
}

static atomic_int done;
static void *short_wait(void *arg) {
    (void)arg;
    uint64_t dt = nap(30000000, 0);
    atomic_store(&done, 1);
    emit('S', dt);
    return NULL;
}

int main(int argc, char **argv) {
    check(argc > 0, 15);
    struct termios saved, raw;
    check(tcgetattr(0, &saved) == 0 && (saved.c_lflag & ISIG), 16);
    raw = saved;
    raw.c_lflag &= ~ISIG;
    check(tcsetattr(0, TCSANOW, &raw) == 0, 17);
    if (!strstr(argv[0], "events")) {
        for (int i = 0; i < 4; ++i) emit('T', nap(100000000, 0));
    } else {
        struct sigaction sa = {.sa_handler = caught};
        sigemptyset(&sa.sa_mask);
        check(!sigaction(SIGALRM, &sa, NULL) && !sigaction(SIGINT, &sa, NULL), 18);
        pthread_t other;
        check(!pthread_create(&other, 0, short_wait, 0), 19);
        emit('L', nap(180000000, 0));
        check(atomic_load(&done) && !pthread_join(other, NULL), 20);
        struct itimerval alarm = {.it_value.tv_usec = 50000};
        uint64_t start = now();
        check(!setitimer(ITIMER_REAL, &alarm, NULL), 21);
        nap(850000000, SIGALRM);
        emit('A', now() - start);
        seen = 0;
        int fds[2];
        check(!pipe(fds), 22);
        struct pollfd poller = { .fd = fds[0], .events = POLLIN };
        start = now();
        check(!poll(&poller, 1, 20) && !poller.revents, 23);
        emit('P', now() - start);
        check(!close(fds[0]) && !close(fds[1]), 24);
    }
    check(!tcsetattr(0, TCSANOW, &saved), 25);
    if (strstr(argv[0], "events")) {
        static const char ready[] = "DEADLINE UART\n";
        check(write(1, ready, sizeof ready - 1) == sizeof ready - 1, 26);
        emit('I', nap(950000000, SIGINT));
    }
    return 0;
}
