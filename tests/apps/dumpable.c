#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "dumpable line %d errno %d\n", __LINE__, errno); exit(1); \
} } while (0)

static int get(void) { return prctl(PR_GET_DUMPABLE, 0UL, 0UL, 0UL, 0UL); }
static int set(unsigned long n) { return prctl(PR_SET_DUMPABLE, n, 0UL, 0UL, 0UL); }

static void joined(pid_t child) {
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && !WEXITSTATUS(status));
}

static void *worker(void *unused) {
    (void)unused;
    CHECK(get() == 1 && !set(0) && get() == 0);
    return NULL;
}

static void exec_check(const char *path, int expect, int drop) {
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(get() == 0 && !set(1));
        if (drop) {
            CHECK(!setgid(1000) && get() == 0 && !set(1));
            CHECK(!setuid(1000) && get() == 0 && !set(1));
        }
        CHECK(!set(0));
        execl(path, path, expect ? "yes" : "no", (char *)NULL);
        CHECK(0);
    }
    joined(pid);
    CHECK(get() == 0);
}

// Both processes have deliberately dropped to the same test UID and GID.
// The child reads no environment content. It checks only open and readlink.
static void proc_check(void) {
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(!setgid(1000) && !setuid(1000) && !set(0));
        for (int allow = 0; allow <= 1; ++allow) {
            CHECK(!set(allow));
            pid_t child = fork();
            CHECK(child >= 0);
            if (!child) {
                char path[64], dst[256];
                snprintf(path, sizeof(path), "/proc/%d/environ", getppid());
                int fd = open(path, O_RDONLY | O_CLOEXEC);
                if (allow) CHECK(fd >= 0 && !close(fd));
                else CHECK(fd < 0 && errno == EACCES);
                snprintf(path, sizeof(path), "/proc/%d/exe", getppid());
                ssize_t n = readlink(path, dst, sizeof(dst));
                if (allow) CHECK(n > 0);
                else CHECK(n < 0 && errno == EACCES);
                _exit(0);
            }
            joined(child);
        }
        _exit(0);
    }
    joined(pid);
}

int main(int argc, char **argv) {
    if (argc == 2 && (!strcmp(argv[1], "yes") || !strcmp(argv[1], "no"))) {
        CHECK(get() == (argv[1][0] == 'y'));
        return 0;
    }
    int guest = argc == 2 && !strcmp(argv[1], "guest");
    CHECK((argc == 1 || guest) && get() == 1);
    pthread_t thread;
    CHECK(!pthread_create(&thread, NULL, worker, NULL) && !pthread_join(thread, NULL));
    CHECK(get() == 0);
    const unsigned long invalid[] = {2, 1UL << 32, ~0UL};
    for (size_t i = 0; i < sizeof invalid / sizeof *invalid; i++)
        CHECK(set(invalid[i]) == -1 && errno == EINVAL && get() == 0);
    execl("/no-such-dumpable-binary", "missing", (char *)NULL);
    CHECK(errno == ENOENT && get() == 0);
    exec_check(argv[0], 1, 0);
    if (guest) {
        exec_check(argv[0], 1, 1);
        exec_check("/execute-only", 0, 1);
        proc_check();
    }
    CHECK(!set(1) && get() == 1);
    puts("dumpable policy passed");
    return 0;
}
