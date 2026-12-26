// Independent Linux PID 1. The server comes byte for byte from the Alpine
// package. Only the client uses these direct LP64 system calls.
#include <stdint.h>
#define BASE 0ul
#include "remote.h"
void child(void) { __builtin_trap(); }
#define say(msg) sys(64, 1, (long)(msg), sizeof(msg) - 1, 0, 0, 0)
#define check(c)                                                                                   \
    do {                                                                                           \
        if (!(c)) {                                                                                \
            say("WEB FAIL " #c "\n");                                                              \
            stop(__LINE__);                                                                        \
        }                                                                                          \
    } while (0)
__attribute__((noreturn)) static void stop(long n) {
    sys(93, n, 0, 0, 0, 0, 0);
    __builtin_unreachable();
}
static long http(unsigned attempts) {
    static const unsigned char sa[16] = {2, 0, 0x46, 0xa0, 127, 0, 0, 1};
    for (unsigned retry = 0; retry < attempts; retry++) {
        long fd = sys(198, 2, 1, 0, 0, 0, 0);
        check(fd >= 0);
        if (!sys(203, fd, (long)sa, 16, 0, 0, 0))
            return fd;
        sys(57, fd, 0, 0, 0, 0, 0);
        long pause[2] = {0, 100000000};
        sys(101, (long)pause, 0, 0, 0, 0, 0);
    }
    return -1;
}
static void get(long fd, const char *msg, long size, unsigned offset, unsigned wanted, int eof) {
    check(sys(64, fd, (long)msg, size, 0, 0, 0) == size);
    unsigned count = 0, headers = 0;
    uint32_t end = 0;
    char buf[8192];
    const char *status = offset ? "HTTP/1.1 206 " : "HTTP/1.1 200 ";
    while (count < wanted || eof) {
        long n = sys(63, fd, (long)buf, sizeof buf, 0, 0, 0);
        check(n >= 0);
        if (!n)
            break;
        for (long i = 0; i < n; i++) {
            if (end != 0x0d0a0d0a) {
                if (headers < 13)
                    check(buf[i] == status[headers]);
                headers++;
                end = (end << 8) | (uint8_t)buf[i];
            } else {
                check((uint8_t)buf[i] == (offset + count) % 251);
                count++;
            }
        }
    }
    check(count == wanted);
}
#if defined(__x86_64__)
__attribute__((force_align_arg_pointer))
#endif
__attribute__((noreturn)) void _start(void) {
    long pid = sys(220, 17, 0, 0, 0, 0, 0);
    check(pid >= 0);
    if (pid == 0) {
        static char *const args[] = {"/usr/sbin/nginx", "-c", "/etc/nginx/nginx.conf", 0};
        static char *const env[] = {"TZ=UTC", 0};
        sys(221, (long)args[0], (long)args, (long)env, 0, 0, 0);
        say("WEB FAIL exec\n");
        stop(99);
    }
    long fd = http(500);
    check(fd >= 0);
#ifdef WEB_KEEPALIVE
    static const char first[] = "GET /fixture HTTP/1.1\r\nHost: localhost\r\n\r\n";
    static const char next[] = "GET /fixture HTTP/1.1\r\nHost: localhost\r\nRange: bytes=13-4109\r\n"
                               "Connection: close\r\n\r\n";
    static const char last[] = "GET /fixture HTTP/1.1\r\nHost: localhost\r\nRange: bytes=65529-131077\r\n"
                               "Connection: close\r\n\r\n";
    get(fd, first, sizeof(first) - 1, 0, 524301, 0);
    long other = http(1);
    check(other >= 0 && other != fd);
    get(other, next, sizeof(next) - 1, 13, 4097, 1);
    get(fd, last, sizeof(last) - 1, 65529, 65549, 1);
    say("WEB PASS sockets=2 reused=1 ranges=4097,65549\n");
#else
    static const char msg[] =
        "GET /fixture HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    get(fd, msg, sizeof(msg) - 1, 0, 524301, 1);
#endif
    say("WEB PASS bytes=524301 tcp=duplex\n");
    check(sys(129, pid, 3, 0, 0, 0, 0) == 0);
    int status = -1;
    check(sys(260, pid, (long)&status, 0, 0, 0, 0) == pid);
    check(status == 0);
    say("WEB PASS graceful\n");
    stop(0);
}
