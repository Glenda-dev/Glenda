// Linux mount introspection, only for a disposable Glenda root.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/syscall.h>
#include <sys/sysinfo.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c)                                                               \
  do {                                                                         \
    if (!(c)) {                                                                \
      fprintf(stderr, "statmount:%d: %s errno=%d\n", __LINE__, #c, errno);     \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
#define FAILS(c, e)                                                            \
  do {                                                                         \
    errno = 0;                                                                 \
    CHECK((c) == -1 && errno == (e));                                          \
  } while (0)
#define ROOT UINT64_MAX
#define ALL 0x12ffU

struct request {
  uint32_t size, spare;
  uint64_t id, param, ns, tail;
};

struct reply {
  uint32_t size, options;
  uint64_t mask;
  uint32_t major, minor;
  uint64_t magic;
  uint32_t flags, type;
  uint64_t id, parent;
  uint32_t old, oldparent;
  uint64_t attr, propagation, peer, master, from;
  uint32_t root, point;
  uint64_t ns;
  uint32_t subtype, source;
  uint64_t arrays[2], supported, spare[45];
  char strings[4096 + 128];
};
_Static_assert(__builtin_offsetof(struct reply, strings) == 512,
               "statmount header");

static long statmnt(struct request *r, struct reply *s, size_t n) {
  return syscall(SYS_statmount, r, s, n, 0);
}
static long list(uint64_t id, uint64_t cursor, uint64_t *dst, size_t n,
                 unsigned flags) {
  struct request r = {.size = 24, .id = id, .param = cursor};
  return syscall(SYS_listmount, &r, dst, n, flags);
}
static uint64_t mntid(const char *path, unsigned mask) {
  struct statx sx;
  CHECK(statx(AT_FDCWD, path, 0, mask, &sx) == 0);
  CHECK((sx.stx_mask & mask) && (sx.stx_attributes & STATX_ATTR_MOUNT_ROOT));
  return sx.stx_mnt_id;
}
static void field(const struct reply *s, unsigned pos, const char *value) {
  CHECK(512 + strlen(value) + 1 + pos <= s->size);
  CHECK(!memcmp(s->strings + pos, value, strlen(value) + 1));
}
static uint64_t query(const char *path, unsigned attr) {
  uint64_t id = mntid(path, STATX_MNT_ID_UNIQUE);
  struct request r = {.size = 32, .id = id, .param = UINT64_MAX};
  struct reply s;
  memset(&s, 0xa5, sizeof s);
  CHECK(statmnt(&r, &s, sizeof s) == 0);
  CHECK(s.size > 512 && s.size <= sizeof s && s.mask == ALL &&
        s.supported == ALL);
  CHECK(s.id == id && s.old == mntid(path, STATX_MNT_ID) && s.ns != 0);
  CHECK((s.attr & 15) == attr && (s.flags & 1) == (attr & 1));
  CHECK(s.propagation == MS_PRIVATE && !s.peer && !s.master && !s.from);
  field(&s, s.point, path);
  field(&s, s.root, "/");
  field(&s, s.options,
        !strcmp(path, "/run")       ? "mode=755"
        : !strcmp(path, "/dev/pts") ? "gid=5,mode=620"
                                    : "");
  struct statfs fs;
  CHECK(statfs(path, &fs) == 0 && (uint64_t)fs.f_type == s.magic);
  FILE *f = fopen("/proc/self/mountinfo", "r");
  CHECK(f);
  char line[512], point[128], kind[32], source[128];
  unsigned old, parent, major, minor, found = 0;
  while (fgets(line, sizeof line, f)) {
    CHECK(sscanf(line, "%u %u %u:%u / %127s %*s - %31s %127s", &old, &parent,
                 &major, &minor, point, kind, source) == 7);
    if (strcmp(point, path))
      continue;
    CHECK(!found++ && s.old == old && s.oldparent == parent &&
          s.major == major && s.minor == minor);
    field(&s, s.type, kind);
    field(&s, s.source, source);
  }
  CHECK(found == 1 && !ferror(f) && fclose(f) == 0);
  const char *parent_path =
      (!strcmp(path, "/dev/pts") || !strcmp(path, "/dev/shm")) ? "/dev"
      : !strcmp(path, "/run/lock")                             ? "/run"
                                                               : "/";
  CHECK(s.parent == mntid(parent_path, STATX_MNT_ID_UNIQUE));
  size_t length = s.size;
  r.ns = s.ns;
  FAILS(statmnt(&r, &s, length - 1), EOVERFLOW);
  CHECK(statmnt(&r, &s, length) == 0 && s.size == length);
  r.ns++;
  FAILS(statmnt(&r, &s, length), ENOENT);
  return id;
}
static void negative(uint64_t root) {
  struct request r = {.size = 24, .id = root, .param = 2};
  struct reply s;
  uint64_t ids[12];
  FAILS(syscall(SYS_statmount, &r, &s, sizeof s, 2), EINVAL);
  FAILS(syscall(SYS_statmount, NULL, &s, sizeof s, 0), EFAULT);
  FAILS(statmnt(&r, NULL, 512), EFAULT);
  FAILS(list(ROOT, 0, NULL, 1, 0), EFAULT);
  FAILS(list(ROOT, 0, ids, 1, 2), EINVAL);
  FAILS(list(ROOT, 0, ids, 1000001, 0), EOVERFLOW);
  FAILS(list(ROOT, 1, ids, 1, 0), EINVAL);
  FAILS(list(1, 0, ids, 1, 0), EINVAL);
  CHECK(list(ROOT, 0, NULL, 0, 0) == 0);
  memset(&s, 0xa5, sizeof s);
  CHECK(statmnt(&r, &s, 16) == 0 && s.size == 16 && s.mask == 2 &&
        s.major == 0xa5a5a5a5U);
  r.param = 1ULL << 62;
  CHECK(statmnt(&r, &s, 512) == 0 && s.size == 512 && !s.mask);
  for (size_t j = 4; j < 512; j++)
    CHECK(!((unsigned char *)&s)[j]);
  r.size = 23;
  FAILS(statmnt(&r, &s, sizeof s), EINVAL);
  r.size = 4097;
  FAILS(statmnt(&r, &s, sizeof s), E2BIG);
  r.size = 40;
  r.tail = 1;
  FAILS(statmnt(&r, &s, sizeof s), E2BIG);
  r.tail = 0;
  r.spare = 1;
  FAILS(statmnt(&r, &s, sizeof s), EINVAL);
  r.spare = 0;
  r.id = 1;
  FAILS(statmnt(&r, &s, sizeof s), EINVAL);
  r.id = ROOT;
  FAILS(statmnt(&r, &s, sizeof s), ENOENT);
  puts("STATMOUNT_ERRORS_PASS");
}
static void paging(uint64_t root) {
  uint64_t ids[16], buf[16];
  long count = list(ROOT, 0, ids, 16, 0);
  CHECK(count >= 7 && count <= 10);
  FILE *f = fopen("/proc/self/mountinfo", "r");
  CHECK(f);
  char line[512], path[128];
  unsigned seen_ids = 0;
  while (fgets(line, sizeof line, f)) {
    CHECK(sscanf(line, "%*s %*s %*s / %127s", path) == 1);
    uint64_t id = mntid(path, STATX_MNT_ID_UNIQUE);
    long i = 0;
    while (i < count && ids[i] != id)
      i++;
    CHECK(i < count && !(seen_ids & (1U << i)));
    seen_ids |= 1U << i;
  }
  CHECK(!ferror(f) && fclose(f) == 0 && seen_ids == (1U << count) - 1);
  for (long i = 1; i < count; i++)
    CHECK(ids[i] > ids[i - 1]);
  CHECK(list(root, 0, buf, 16, 0) == count - 1);
  for (long i = 0; i < count - 1; i++)
    CHECK(buf[i] != root);
  uint64_t dev = mntid("/dev", STATX_MNT_ID_UNIQUE);
  CHECK(list(dev, 0, buf, 16, 0) == 2);
  uint64_t pts = mntid("/dev/pts", STATX_MNT_ID_UNIQUE),
           shm = mntid("/dev/shm", STATX_MNT_ID_UNIQUE);
  CHECK((buf[0] == pts && buf[1] == shm) || (buf[0] == shm && buf[1] == pts));
  CHECK(list(pts, 0, buf, 16, 0) == 0);
  for (unsigned rev = 0; rev <= 1; rev++) {
    long seen = 0;
    uint64_t last = 0;
    for (;;) {
      long n = list(ROOT, last, buf, 2, rev);
      CHECK(n >= 0 && n <= 2 && seen + n <= count);
      if (!n)
        break;
      for (long j = 0; j < n; j++, seen++)
        CHECK(buf[j] == ids[rev ? count - 1 - seen : seen]);
      last = buf[n - 1];
    }
    CHECK(seen == count);
  }
}
static void privileges(uint64_t root) {
  for (int jail = 0; jail < 2; jail++) {
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
      struct request r = {.size = 24, .id = root, .param = 2};
      struct reply s;
      uint64_t id;
      if (jail) {
        CHECK(chroot("/root") == 0 && chdir("/") == 0);
        FAILS(statmnt(&r, &s, sizeof s), EPERM);
        FAILS(list(ROOT, 0, &id, 1, 0), EPERM);
      } else {
        CHECK(setuid(65534) == 0);
        CHECK(statmnt(&r, &s, sizeof s) == 0 && s.id == root);
        CHECK(list(ROOT, 0, &id, 1, 0) == 1);
      }
      _exit(0);
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) &&
          !WEXITSTATUS(status));
  }
  puts("STATMOUNT_POLICY_PASS");
}
static void reconfigure(const char *path, const char *key, const char *value,
                        const char *expected) {
  struct request r = {
      .size = 24, .id = mntid(path, STATX_MNT_ID_UNIQUE), .param = 128};
  int dir = open(path, O_PATH | O_DIRECTORY);
  CHECK(dir >= 0);
  int fd = syscall(SYS_fspick, dir, "", 8);
  CHECK(close(dir) == 0);
  CHECK(fd >= 0);
  CHECK(syscall(SYS_fsconfig, fd, 1, key, value, 0) == 0);
  CHECK(syscall(SYS_fsconfig, fd, 7, NULL, NULL, 0) == 0);
  CHECK(close(fd) == 0);
  struct reply s;
  CHECK(statmnt(&r, &s, sizeof s) == 0 && s.mask == 128 && !s.options);
  field(&s, s.options, expected);
}

static void options(void) {
  reconfigure("/dev/pts", "mode", "600", "gid=5,mode=600");
  reconfigure("/dev/pts", "mode", "620", "gid=5,mode=620");
  struct sysinfo info;
  CHECK(sysinfo(&info) == 0 && info.totalram && info.mem_unit);
  unsigned long pages =
      (((info.totalram * info.mem_unit) & ~4095UL) / 10 + 4095) / 4096;
  char expected[64];
  CHECK(snprintf(expected, sizeof expected, "size=%luk,mode=755", pages * 4) >
        0);
  reconfigure("/run", "size", "10%", expected);
  reconfigure("/run", "size", "0", "mode=755");

  int fd = syscall(SYS_fsopen, "tmpfs", 0);
  CHECK(fd >= 0);
  CHECK(syscall(SYS_fsconfig, fd, 1, "size", "2m", 0) == 0);
  CHECK(syscall(SYS_fsconfig, fd, 1, "mode", "0750", 0) == 0);
  CHECK(syscall(SYS_fsconfig, fd, 6, NULL, NULL, 0) == 0);
  int tree = syscall(SYS_fsmount, fd, 0, MS_NODEV);
  CHECK(tree >= 0 && close(fd) == 0);
  CHECK(syscall(SYS_move_mount, tree, "", AT_FDCWD, "/tmp", 4) == 0);
  CHECK(close(tree) == 0);
  struct request r = {
      .size = 24, .id = mntid("/tmp", STATX_MNT_ID_UNIQUE), .param = 128};
  struct reply s;
  CHECK(statmnt(&r, &s, sizeof s) == 0 && s.mask == 128 && !s.options);
  field(&s, s.options, "size=2048k,mode=750");
  CHECK(chmod("/tmp", 0700) == 0);
  reconfigure("/tmp", "size", "3m", "size=3072k,mode=750");
  CHECK(umount("/tmp") == 0);
}
int main(int argc, char **argv) {
  CHECK(argc == 2 && !strcmp(argv[1], "--private-guest"));
  CHECK(chdir("/") == 0);
  uint64_t root = query("/", 0);
  const char *points[] = {"/proc",    "/sys", "/dev",
                          "/dev/pts", "/run", "/dev/shm"};
  for (unsigned j = 0; j < sizeof points / sizeof *points; j++)
    query(points[j], 0);
  negative(root);
  privileges(root);
  if (mkdir("/run/lock", 0755) < 0)
    CHECK(errno == EEXIST);
  CHECK(mount("tmpfs", "/run/lock", "tmpfs", MS_NODEV | MS_NOSUID, NULL) == 0);
  uint64_t lock = query("/run/lock", MS_NODEV | MS_NOSUID), child = 0;
  CHECK(list(mntid("/run", STATX_MNT_ID_UNIQUE), 0, &child, 1, 0) == 1 &&
        child == lock);
  paging(root);
  puts("STATMOUNT_LIST_PASS");
  const char *alias = "/root/mount-alias";
  CHECK(mkdir(alias, 0700) == 0);
  options();
  uint64_t tmp = 0, bind = 0;
  for (unsigned round = 0; round < 2; round++) {
    CHECK(mount("tmpfs", "/tmp", "tmpfs", MS_NODEV, NULL) == 0);
    uint64_t now = query("/tmp", MS_NODEV);
    CHECK(now != tmp);
    tmp = now;
    CHECK(mount("tmpfs", "/tmp", "tmpfs", MS_REMOUNT | MS_RDONLY, NULL) == 0);
    CHECK(query("/tmp", MS_RDONLY) == tmp);
    CHECK(mount("/", alias, NULL, MS_BIND, NULL) == 0);
    now = query(alias, 0);
    CHECK(now != bind && now != root);
    bind = now;
    paging(root);
    CHECK(umount(alias) == 0 && umount("/tmp") == 0);
    struct request r = {.size = 24, .id = bind, .param = 2};
    struct reply s;
    FAILS(statmnt(&r, &s, sizeof s), ENOENT);
    FAILS(list(tmp, 0, &now, 1, 0), ENOENT);
  }
  CHECK(umount("/run/lock") == 0);
  CHECK(rmdir(alias) == 0);
  puts("STATMOUNT_PASS");
  return 0;
}
