// Independent Linux ABI probe. The host checks the text against the boot
// record, including a second sample after running real user instructions.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <string.h>
#include <sys/syscall.h>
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
    unsigned long start = now(), value = 0;
    do {
        for (unsigned i = 0; i < 100000; ++i) {
            value += i;
            __asm__ volatile("" : "+r"(value));
        }
        if (syscall(SYS_sched_yield))
            return 6;
    } while (now() - start < 100000000UL);
    show("SMP_STAT_AFTER\n", "/proc/stat");
    return write(1, "SMP_VIEWS_OK\n", 13) == 13 ? 0 : 7;
}
