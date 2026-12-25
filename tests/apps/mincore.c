// Check Linux mincore through the unmodified libc syscall wrapper.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { \
    fprintf(stderr, "mincore check %d failed, errno %d\n", __LINE__, errno); \
    exit(1); \
} } while (0)
#define FAILS(x, e) do { errno = 0; CHECK((x) == -1 && errno == (e)); } while (0)
enum { page = 4096, pages = 4099 };

static long probe(void *start, size_t len, void *result) {
    return syscall(SYS_mincore, start, len, result);
}

static unsigned char *region(size_t n, int prot) {
    void *p = mmap(NULL, page * n, prot, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(p != MAP_FAILED);
    return p;
}

static void boundaries(void) {
    unsigned char *a = region(4, PROT_READ | PROT_WRITE);
    unsigned char *v = region(2, PROT_READ | PROT_WRITE);
    memset(a, 42, 4 * page);
    memset(v, 0xa5, 2 * page);
    CHECK(probe(NULL, 0, NULL) == 0);
    FAILS(probe(a + 1, 0, v), EINVAL);
    FAILS(probe(a + 1, page, v), EINVAL);
    FAILS(probe(NULL, 1, v), ENOMEM);
    FAILS(probe(a, SIZE_MAX, v), ENOMEM);
    FAILS(probe(a, 1, NULL), EFAULT);
    FAILS(probe(a, 1, (void *)UINTPTR_MAX), EFAULT);
    CHECK(v[0] == 0xa5);
    CHECK(probe(a, page + 1, v + page - 1) == 0);
    CHECK(v[page-2] == 0xa5 && v[page-1] == 1 && v[page] == 1 && v[page+1] == 0xa5);
    CHECK(mprotect(v + page, page, PROT_READ) == 0);
    FAILS(probe(a, 2 * page, v + page - 1), EFAULT);
    CHECK(mprotect(a + page, page, PROT_NONE) == 0);
    CHECK(probe(a, 4 * page, v) == 0);
    CHECK(!memcmp(v, "\1\1\1\1", 4) && v[4] == 0xa5);
    CHECK(munmap(a + page, page) == 0);
    memset(v, 0xa5, 4);
    FAILS(probe(a, 4 * page, v), ENOMEM);
    CHECK(v[0] == 1 && v[1] == 0xa5 && v[2] == 0xa5 && v[3] == 0xa5);
    FAILS(probe(a + page, 1, v), ENOMEM);
    CHECK(munmap(a, 4 * page) == 0 && munmap(v, 2 * page) == 0);
}

static void sparse(void) {
    unsigned char *a = region(pages, PROT_NONE);
    unsigned char v[pages + 2];
    memset(v, 0xa5, sizeof v);
    CHECK(probe(a, pages * page, v + 1) == 0);
    for (int i = 1; i <= pages; i++) CHECK(v[i] == 0);
    CHECK(mprotect(a + 4095 * page, 2 * page, PROT_READ | PROT_WRITE) == 0);
    a[4095 * page] = 17;
    a[4096 * page] = 23;
    CHECK(probe(a, (pages - 1) * page + 1, v + 1) == 0);
    for (int i = 0; i < pages; i++) CHECK(v[i+1] == (i == 4095 || i == 4096));
    CHECK(v[0] == 0xa5 && v[pages+1] == 0xa5);
    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        unsigned char b;
        a[4095 * page] = 99;
        CHECK(munmap(a + 4096 * page, page) == 0);
        CHECK(probe(a + 4095 * page, 1, &b) == 0 && b == 1);
        FAILS(probe(a + 4096 * page, 1, &b), ENOMEM);
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    CHECK(probe(a + 4095 * page, 2 * page, v) == 0 && v[0] == 1 && v[1] == 1);
    CHECK(a[4095 * page] == 17 && a[4096 * page] == 23);
    CHECK(munmap(a, pages * page) == 0);
}

static void file_backing(void) {
    char name[] = "/tmp/mincore-XXXXXX";
    int fd = mkstemp(name);
    CHECK(fd >= 0 && unlink(name) == 0 && ftruncate(fd, page) == 0);
    CHECK(pwrite(fd, "Q", 1, 0) == 1);
    unsigned char *a = mmap(NULL, page, PROT_READ, MAP_PRIVATE, fd, 0), v;
    CHECK(a != MAP_FAILED && a[0] == 'Q');
    CHECK(close(fd) == 0 && probe(a, page, &v) == 0 && v == 1);
    CHECK(munmap(a, page) == 0);
}

int main(void) {
    CHECK(sysconf(_SC_PAGESIZE) == page);
    boundaries();
    sparse();
    file_backing();
    puts("mincore passed");
    return 0;
}
