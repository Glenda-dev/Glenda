// Independent Linux ABI probe. The host checks the text against the boot
// record, including a second sample after running real user instructions.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static void show(const char *name, const char *path) {
    char buf[4096];
    int fd = open(path, O_RDONLY);
    if (fd < 0)
        _exit(11);
    ssize_t n = read(fd, buf, sizeof buf);
    if (n <= 0 || n == sizeof buf || buf[n-1] != '\n' || close(fd))
        _exit(12);
    if (write(1, name, strlen(name)) != (ssize_t)strlen(name) || write(1, buf, n) != n)
        _exit(13);
}

static unsigned long now(void) {
    struct timespec t;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t))
        _exit(14);
    return t.tv_sec * 1000000000UL + t.tv_nsec;
}

// Each CPU row truncates to 10 ms. With eight CPUs a short
// wall-clock interval can leave every row below one tick. Require
// 120 ms of actual user execution, not elapsed or service time.
static unsigned long user_us(void) {
    struct rusage value;
    if (syscall(SYS_getrusage, RUSAGE_THREAD, &value) ||
        value.ru_utime.tv_usec < 0 || value.ru_utime.tv_usec >= 1000000)
        _exit(15);
    return value.ru_utime.tv_sec * 1000000UL + value.ru_utime.tv_usec;
}

int main(void) {
    unsigned long words[4] = {0};
    if (syscall(SYS_sched_getaffinity, 0, 7, words) != -1 || errno != EINVAL)
        return 1;
    long len = syscall(SYS_sched_getaffinity, 0, sizeof words, words);
    if (len < 8 || len > sizeof words || len % 8 || !words[0] || words[1] || words[2] || words[3])
        return 2;
    unsigned cpu = ~0u, node = ~0u;
    if (syscall(SYS_getcpu, &cpu, &node, NULL) || cpu >= 8 || !(words[0] & (1UL << cpu)) || node)
        return 3;
    if (syscall(SYS_getcpu, NULL, NULL, NULL))
        return 4;
    char mask[] = "SMP_AFFINITY 00000000\n";
    for (unsigned i = 0; i < 8; ++i)
        mask[sizeof mask - 3 - i] = '0' + ((words[0] >> i) & 1);
    if (write(1, mask, sizeof mask - 1) != sizeof mask - 1)
        return 5;
    show("SMP_ONLINE\n", "/sys/devices/system/cpu/online");
    show("SMP_CPUINFO\n", "/proc/cpuinfo");
    show("SMP_STAT_BEFORE\n", "/proc/stat");
    // Give each CPU an interval with no runnable task. CPU rows must
    // include open sleeps without waking other CPUs for the read.
    struct timespec pause = {0, 150000000};
    if (nanosleep(&pause, NULL))
        return 8;
    show("SMP_STAT_PARKED\n", "/proc/stat");
    // A yield with only one runnable thread need not cause a switch.
    pid_t child = fork();
    if (!child) _exit(37);
    int status;
    if (child < 0 || waitpid(child, &status, 0) != child ||
        !WIFEXITED(status) || WEXITSTATUS(status) != 37)
        return 9;
    unsigned long start = now(), user = user_us(), value = 0;
    do {
        for (unsigned i = 0; i < 500000; ++i) {
            value += i;
            __asm__ volatile("" : "+r"(value));
        }
        if (syscall(SYS_sched_yield) || now() - start > 15000000000UL)
            return 6;
    } while (user_us() < user + 120000UL);
    show("SMP_STAT_AFTER\n", "/proc/stat");
    return write(1, "SMP_VIEWS_OK\n", 13) == 13 ? 0 : 7;
}
