// Back only mallocng's anonymous data groups with pages of the prejoined
// GNA1 heap. Metadata still uses brk. User mmap, stack and guards stay native.
#include <sys/mman.h>
#define ARENA_PAGES 2048
static U arena;
static unsigned char used[ARENA_PAGES];
static int arena_lock;

hidden void __g_arena_atfork(int stage) {
  if (!arena)
    return;
  if (stage < 0) {
    while (__atomic_exchange_n(&arena_lock, 1, __ATOMIC_ACQUIRE))
      a_spin();
  } else {
    __atomic_store_n(&arena_lock, 0, __ATOMIC_RELEASE);
  }
}

static int in_arena(void *p) {
  return arena && (U)p - arena < ARENA_PAGES * 4096;
}

hidden void *__g_group(void *addr, size_t bytes, int prot, int flags, int fd,
                       off_t off) {
  if (!arena || addr || prot != (PROT_READ | PROT_WRITE) ||
      flags != (MAP_PRIVATE | MAP_ANONYMOUS) || fd != -1 || off)
    return __mmap(addr, bytes, prot, flags, fd, off);
  if (bytes && bytes <= ARENA_PAGES * 4096) {
    U n = (bytes + 4095) / 4096, run = 0;
    __g_arena_atfork(-1);
    for (U i = 0; i < ARENA_PAGES; i++) {
      run = used[i] ? 0 : run + 1;
      if (run == n) {
        U start = i + 1 - n;
        memset(used + start, 1, n);
        __g_arena_atfork(0);
        return memset((void *)(arena + start * 4096), 0, n * 4096);
      }
    }
    __g_arena_atfork(0);
  }
  errno = ENOMEM;
  return MAP_FAILED;
}

hidden int __g_group_free(void *p, size_t bytes) {
  if (!in_arena(p))
    return __munmap(p, bytes);
  U start = ((U)p - arena) / 4096;
  if (((U)p & 4095) || !bytes || bytes > (ARENA_PAGES - start) * 4096)
    a_crash();
  U n = (bytes + 4095) / 4096;
  __g_arena_atfork(-1);
  for (U i = 0; i < n; i++)
    if (!used[start + i])
      a_crash();
  memset(used + start, 0, n);
  __g_arena_atfork(0);
  return 0;
}

hidden void *__g_group_resize(void *p, size_t old, size_t bytes, int flags) {
  // Let mallocng perform its normal allocate/copy/free fallback.
  if (in_arena(p))
    return MAP_FAILED;
  return __mremap(p, old, bytes, flags);
}
