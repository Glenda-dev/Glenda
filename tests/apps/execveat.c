// Exercise Linux execveat through the guest musl syscall ABI.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)

static int launch(int fd, const char *name, int flags, int error)
{
    char expected[128];
    if (*name == '/')
        snprintf(expected, sizeof(expected), "%s", name);
    else
        snprintf(expected, sizeof(expected), "/dev/fd/%d%s%s", fd, *name ? "/" : "", name);
    char *args[] = {"custom", expected, NULL};
    char *env[] = {"LANG=C", NULL};
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        long result = syscall(SYS_execveat, fd, name, args, env, flags);
        _exit(result == -1 && error && errno == error ? 0 : 100 + errno);
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status));
    CHECK(WEXITSTATUS(status) == (error ? 0 : 31));
    return 0;
}

int main(int argc, char **argv)
{
    if (argc == 2) {
        const char *execfn = (const char *)getauxval(AT_EXECFN);
        CHECK(!strcmp(argv[0], "custom") && execfn && !strcmp(execfn, argv[1]));
        return 31;
    }
    int dir = open(".", O_DIRECTORY | O_CLOEXEC);
    int fd = open("check-at", O_PATH | O_CLOEXEC);
    CHECK(dir >= 0 && fd >= 0);
    CHECK(launch(dir, "check-at", 0, 0) == 0);
    CHECK(launch(-1, "/check-at", 0, 0) == 0);
    CHECK(launch(fd, "", 0, ENOENT) == 0);
    CHECK(launch(-1, "", AT_EMPTY_PATH, EBADF) == 0);
    CHECK(launch(dir, "", AT_EMPTY_PATH, EACCES) == 0);
    CHECK(launch(fd, "check-at", 0, ENOTDIR) == 0);
    CHECK(launch(fd, "", 0x200, EINVAL) == 0);
    CHECK(symlink("check-at", "at-link") == 0);
    CHECK(launch(dir, "at-link", AT_SYMLINK_NOFOLLOW, ELOOP) == 0);
    CHECK(launch(dir, "at-link", 0, 0) == 0);
    CHECK(unlink("at-link") == 0);
    int script = open("at-script", O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0755);
    CHECK(script >= 0);
    const char data[] = "#!/bin/sh\nexit 31\n";
    CHECK(write(script, data, sizeof(data)-1) == sizeof(data)-1 && close(script) == 0);
    CHECK(launch(dir, "at-script", 0, ENOENT) == 0);
    CHECK(launch(-1, "/at-script", 0, 0) == 0);
    CHECK(unlink("at-script") == 0);
    CHECK(rename("check-at", "moved-at") == 0);
    CHECK(launch(fd, "", AT_EMPTY_PATH, 0) == 0);
    CHECK(close(fd) == 0 && close(dir) == 0);
    CHECK(rename("moved-at", "check-at") == 0);
    puts("execveat dirfd empty path shebang passed");
    return 0;
}
