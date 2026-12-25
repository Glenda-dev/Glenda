// Exercise a shrinking process root, including inherited descriptors and exec.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
#define FAILS(c, err) CHECK((c) == -1 && errno == (err))

static int wait_for(pid_t child, int expected)
{
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status));
    CHECK(WEXITSTATUS(status) == expected);
    return 0;
}

int main(int argc, char **argv)
{
    struct stat st, ref;
    char cwd[128];
    if (argc == 2 && !strcmp(argv[1], "inside")) {
        CHECK(getcwd(cwd, sizeof(cwd)) && !strcmp(cwd, "/sub"));
        CHECK(stat("/inside", &st) == 0 && stat("../../inside", &ref) == 0 && st.st_ino == ref.st_ino);
        FAILS(stat("/outside", &st), ENOENT);
        CHECK(chroot(".") == 0);
        CHECK(getcwd(cwd, sizeof(cwd)) && !strcmp(cwd, "/"));
        FAILS(stat("../../inside", &st), ENOENT);
        return 42;
    }
    CHECK(chdir("/") == 0);
    int outside = open("/", O_DIRECTORY), inside = open("/jail/sub", O_DIRECTORY);
    int file = open("/outside", O_PATH);
    CHECK(outside >= 0 && inside >= 0 && file >= 0);
    CHECK(symlink("/inside", "/jail/absolute") == 0);
    CHECK(symlink("../../../inside", "/jail/sub/relative") == 0);
    CHECK(symlink("/outside", "/jail/outside-link") == 0);
    CHECK(symlink("/jail", "/entry") == 0);
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(setuid(1234) == 0);
        FAILS(chroot("/jail"), EPERM);
        return 17;
    }
    CHECK(wait_for(pid, 17) == 0);
    FAILS(chroot("/missing"), ENOENT);
    FAILS(chroot("/outside"), ENOTDIR);
    FAILS(chroot("/proc"), EXDEV);
    CHECK(stat("/outside", &st) == 0);
    CHECK(chroot("/entry") == 0);
    FAILS(open("outside", O_RDONLY), EACCES);
    FAILS(openat(outside, "outside", O_RDONLY), EACCES);
    FAILS(fchdir(outside), EACCES);
    FAILS(linkat(file, "", AT_FDCWD, "/imported", AT_EMPTY_PATH), EACCES);
    char *args[] = {"inner", "inside", NULL};
    FAILS(syscall(SYS_execveat, file, "", args, NULL, AT_EMPTY_PATH), EACCES);
    FAILS(mount("/", "/", NULL, MS_BIND, NULL), EPERM);
    CHECK(chdir("/") == 0 && getcwd(cwd, sizeof(cwd)) && !strcmp(cwd, "/"));
    FAILS(stat("/outside-link", &st), ENOENT);
    FAILS(stat("/../../outside", &st), ENOENT);
    CHECK(stat("/inside", &ref) == 0);
    CHECK(stat("/absolute", &st) == 0 && st.st_ino == ref.st_ino);
    CHECK(fstatat(inside, "relative", &st, 0) == 0 && st.st_ino == ref.st_ino);
    CHECK(fchdir(inside) == 0);
    CHECK(getcwd(cwd, sizeof(cwd)) && !strcmp(cwd, "/sub"));
    pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        execve("/inside", args, NULL);
        return 2;
    }
    CHECK(wait_for(pid, 42) == 0);
    CHECK(stat("/inside", &st) == 0 && st.st_ino == ref.st_ino);
    puts("chroot directory symlink fork exec passed");
    return 0;
}
