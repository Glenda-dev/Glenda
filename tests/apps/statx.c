// Run only on a disposable Glenda root. This test changes the mount namespace.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/mount.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <unistd.h>

static const char *where = "setup";
#define CHECK(expr)                                                            \
  do {                                                                         \
    if (!(expr)) {                                                             \
      fprintf(stderr, "statx:%d %s: %s errno=%d\n", __LINE__, where, #expr,    \
              errno);                                                          \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
#define FAILS(expr, error)                                                     \
  do {                                                                         \
    errno = 0;                                                                 \
    CHECK((expr) == -1 && errno == (error));                                   \
  } while (0)

struct identity {
  unsigned id, major, minor;
  uint64_t unique;
};

static struct identity lookup(const char *path, int present) {
  FILE *f = fopen("/proc/self/mountinfo", "r");
  CHECK(f);
  struct identity result = {0};
  char line[1024], target[256];
  while (fgets(line, sizeof line, f)) {
    struct identity row = {0};
    CHECK(strchr(line, '\n'));
    CHECK(sscanf(line, "%u %*u %u:%u %*s %255s", &row.id, &row.major,
                 &row.minor, target) == 4);
    if (strcmp(path, target) == 0) {
      CHECK(row.id && !result.id);
      result = row;
    }
  }
  CHECK(!ferror(f) && fclose(f) == 0);
  CHECK((result.id != 0) == present);
  return result;
}

static void same(const struct stat *s, const struct statx *x) {
  CHECK(s->st_ino == x->stx_ino && s->st_mode == x->stx_mode);
  CHECK(s->st_nlink == x->stx_nlink && s->st_uid == x->stx_uid &&
        s->st_gid == x->stx_gid);
  CHECK((uint64_t)s->st_size == x->stx_size &&
        (uint64_t)s->st_blocks == x->stx_blocks);
  CHECK(major(s->st_dev) == x->stx_dev_major &&
        minor(s->st_dev) == x->stx_dev_minor);
  CHECK(major(s->st_rdev) == x->stx_rdev_major &&
        minor(s->st_rdev) == x->stx_rdev_minor);
}

static struct statx query(int fd, const char *path, int flags, unsigned mask,
                          struct identity *mount, int root) {
  struct statx x;
  memset(&x, 0xa5, sizeof x);
  CHECK(syscall(SYS_statx, fd, path, flags, mask, &x) == 0);
  unsigned kind =
      (mask & STATX_MNT_ID_UNIQUE) ? STATX_MNT_ID_UNIQUE : STATX_MNT_ID;
  CHECK(x.stx_mask == (STATX_BASIC_STATS | (mount ? kind : 0)));
  CHECK(x.stx_attributes_mask == (mount ? STATX_ATTR_MOUNT_ROOT : 0));
  CHECK(x.stx_attributes == (root ? STATX_ATTR_MOUNT_ROOT : 0));
  CHECK(!x.stx_btime.tv_sec && !x.stx_btime.tv_nsec);
  if (!mount) {
    CHECK(x.stx_mnt_id == 0);
  } else {
    CHECK(x.stx_dev_major == mount->major && x.stx_dev_minor == mount->minor);
    if (kind == STATX_MNT_ID) {
      CHECK(x.stx_mnt_id == mount->id);
    } else {
      CHECK(x.stx_mnt_id && x.stx_mnt_id != mount->id);
      if (!mount->unique)
        mount->unique = x.stx_mnt_id;
      CHECK(x.stx_mnt_id == mount->unique);
    }
  }
  return x;
}

static void descriptor(int fd, struct identity *mount, int root) {
  struct stat s;
  struct statx x = query(fd, "", AT_EMPTY_PATH, 0x5109, mount, root);
  CHECK(fstat(fd, &s) == 0);
  struct statx libc;
  CHECK(statx(fd, "", AT_EMPTY_PATH, 0x5109, &libc) == 0);
  CHECK(libc.stx_mask == x.stx_mask && libc.stx_mnt_id == x.stx_mnt_id);
  same(&s, &libc);
  same(&s, &x);
  CHECK(fstatat(fd, "", &s, AT_EMPTY_PATH) == 0);
  same(&s, &x);
  x = query(fd, NULL, AT_EMPTY_PATH, STATX_MNT_ID, mount, root);
  same(&s, &x);
}

static void check_path(const char *path, struct identity *mount, int root) {
  where = path;
  struct stat s;
  struct statx x =
      query(AT_FDCWD, path, 0, STATX_BASIC_STATS | STATX_MNT_ID, mount, root);
  CHECK(stat(path, &s) == 0);
  same(&s, &x);
  x = query(AT_FDCWD, path, AT_STATX_DONT_SYNC, STATX_MNT_ID_UNIQUE, mount,
            root);
  CHECK(fstatat(AT_FDCWD, path, &s, 0) == 0);
  same(&s, &x);
  int fd = open(path, O_RDONLY | O_CLOEXEC);
  CHECK(fd >= 0);
  descriptor(fd, mount, root);
  CHECK(close(fd) == 0);
}

static void errors(void) {
  where = "flags";
  struct statx x;
  FAILS(syscall(SYS_statx, AT_FDCWD, "/", 0, 0x80000000U, &x), EINVAL);
  FAILS(syscall(SYS_statx, AT_FDCWD, "/", AT_STATX_SYNC_TYPE, 0, &x), EINVAL);
  FAILS(syscall(SYS_statx, AT_FDCWD, "/", 1, 0, &x), EINVAL);
  FAILS(syscall(SYS_statx, -1, "", AT_EMPTY_PATH, 0, &x), EBADF);
  FAILS(syscall(SYS_statx, AT_FDCWD, "", 0, 0, &x), ENOENT);
  FAILS(syscall(SYS_statx, AT_FDCWD, NULL, 0, 0, &x), EFAULT);
  FAILS(syscall(SYS_statx, AT_FDCWD, "/", 0, 0, NULL), EFAULT);
#ifdef SYS_fstat
  struct stat s;
  FAILS(syscall(SYS_fstat, AT_FDCWD, &s), EBADF);
#endif
  puts("STATX_FLAGS_PASS");
}

static void anonymous(void) {
  int p[2];
  where = "pipe";
  CHECK(pipe(p) == 0);
  descriptor(p[0], NULL, 0);
  CHECK(close(p[0]) == 0 && close(p[1]) == 0);
  where = "eventfd";
  int fd = eventfd(0, EFD_CLOEXEC);
  CHECK(fd >= 0);
  descriptor(fd, NULL, 0);
  CHECK(close(fd) == 0);
  where = "socket";
  fd = socket(AF_UNIX, SOCK_STREAM, 0);
  CHECK(fd >= 0);
  descriptor(fd, NULL, 0);
  CHECK(close(fd) == 0);
  puts("STATX_ANON_PASS");
}

static void symlinks(struct identity *root, struct identity *proc) {
  const char *link = "/root/statx-link";
  where = link;
  CHECK(symlink("/proc", link) == 0);
  struct stat s;
  struct statx x = query(AT_FDCWD, link, AT_SYMLINK_NOFOLLOW, 0x5109, root, 0);
  CHECK(S_ISLNK(x.stx_mode) &&
        fstatat(AT_FDCWD, link, &s, AT_SYMLINK_NOFOLLOW) == 0);
  same(&s, &x);
  check_path(link, proc, 1);
  CHECK(unlink(link) == 0);
}

static void temporary(struct identity *root) {
  where = "/tmp";
  lookup("/tmp", 0);
  check_path("/tmp", root, 0);
  uint64_t old = 0;
  for (int i = 0; i < 2; ++i) {
    CHECK(mount("tmpfs", "/tmp", "tmpfs", 0, NULL) == 0);
    struct identity tmp = lookup("/tmp", 1);
    check_path("/tmp", &tmp, 1);
    CHECK(tmp.unique != old && tmp.unique != root->unique &&
          tmp.id != root->id);
    old = tmp.unique;
    int fd = open("/tmp/probe", O_RDWR | O_CREAT | O_EXCL, 0600);
    CHECK(fd >= 0 && write(fd, "abc", 3) == 3);
    descriptor(fd, &tmp, 0);
    CHECK(close(fd) == 0);
    check_path("/tmp/probe", &tmp, 0);
    CHECK(mount("tmpfs", "/tmp", "tmpfs", MS_REMOUNT | MS_RDONLY, NULL) == 0);
    check_path("/tmp", &tmp, 1);
    check_path("/tmp/probe", &tmp, 0);
    CHECK(umount("/tmp") == 0);
    lookup("/tmp", 0);
    check_path("/tmp", root, 0);
  }
  puts("STATX_TMPFS_PASS");
}

static void binding(struct identity *root) {
  const char *path = "/root/statx-bind";
  where = path;
  CHECK(mkdir(path, 0700) == 0);
  uint64_t old = 0;
  for (int i = 0; i < 2; ++i) {
    CHECK(mount("/", path, NULL, MS_BIND, NULL) == 0);
    struct identity bind = lookup(path, 1);
    check_path(path, &bind, 1);
    CHECK(bind.id != root->id && bind.unique != root->unique &&
          bind.unique != old);
    CHECK(bind.major == root->major && bind.minor == root->minor);
    old = bind.unique;
    int dir = open(path, O_RDONLY | O_DIRECTORY);
    CHECK(dir >= 0);
    struct stat s;
    CHECK(fstatat(dir, "statx", &s, 0) == 0);
    struct statx x = query(dir, "statx", AT_STATX_FORCE_SYNC, 0x5109, &bind, 0);
    same(&s, &x);
    CHECK(stat("/statx", &s) == 0);
    same(&s, &x);
    CHECK(close(dir) == 0 && umount(path) == 0);
    lookup(path, 0);
    check_path(path, root, 0);
  }
  CHECK(rmdir(path) == 0);
  puts("STATX_BIND_PASS");
}

int main(int argc, char **argv) {
  CHECK(argc == 2 && !strcmp(argv[1], "--private-guest"));
  errors();
  CHECK(chdir("/") == 0);
  struct identity root = lookup("/", 1);
  check_path("/", &root, 1);
  query(AT_FDCWD, "", AT_EMPTY_PATH, 0, &root, 1);
  check_path("/statx", &root, 0);
  const char *paths[] = {"/proc",    "/sys", "/dev",
                         "/dev/pts", "/run", "/dev/shm"};
  for (unsigned i = 0; i < sizeof paths / sizeof paths[0]; ++i) {
    struct identity m = lookup(paths[i], 1);
    check_path(paths[i], &m, 1);
    CHECK(m.id != root.id && m.unique != root.unique);
    if (!strcmp(paths[i], "/dev"))
      check_path("/dev/null", &m, 0);
    if (!strcmp(paths[i], "/proc")) {
      check_path("/proc/self/mountinfo", &m, 0);
      symlinks(&root, &m);
    }
  }
  puts("STATX_PATHS_PASS");
  temporary(&root);
  binding(&root);
  anonymous();
  puts("STATX_PASS");
  return 0;
}
