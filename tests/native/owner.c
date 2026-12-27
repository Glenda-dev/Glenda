// Static musl probe. Use the same GNA1 handles, GUB1 and B2 submission
// adapter as platform.c, and allow the join owner to leave before its target.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
typedef unsigned long U;
extern long __g_request(U, U, U, U, U, void *, U);
static const U *const boot = (void *)0x50000;
static _Atomic U target_id, release_target;
static U *out;
static U target_result;
static volatile _Thread_local U tls = 17;
static const U *binding(void) {
  U tid = gettid(), slot = 1 + (tid - 1) % 64;
  if (slot < 2)
    return NULL;
  const U *b = (void *)(0x80000 + (slot - 2) * 12 * 4096 + 8 * 4096);
  return b[0] == 0x131425547UL && b[2] == tid && b[5] + 8 * 4096 == (U)b ? b
                                                                         : NULL;
}
static U handle(const char *name) {
  const U *cap = boot + 8 + (unsigned)boot[6] + 2 * (boot[6] >> 32);
  for (U i = 0; i < boot[7]; i++, cap += 3)
    if (cap[0] >> 32 == strlen(name) &&
        !memcmp((char *)boot + (unsigned)cap[0], name, strlen(name)))
      return cap[2];
  return 0;
}
static void *target(void *arg) {
  tls = 32;
  target_id = gettid();
  while (!release_target)
    sched_yield();
  return tls == 32 ? arg : NULL;
}
static void *owner(void *arg) {
  const U *b = binding();
  if (!b || tls != 17)
    return (void *)31;
  U seq = (1UL << 40) + 16 * b[2];
  if (!arg) {
    // A prepared stack cannot disappear. Mutating the TLS initializer
    // before start must invalidate the launch and still allow abandonment.
    U bytes = 65536;
    void *stack = mmap(NULL, bytes, PROT_READ | PROT_WRITE,
                       MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (stack == MAP_FAILED)
      return (void *)51;
    volatile U initializer = (U)&tls + 1;
    U prep[] = {handle("rt.threads"), boot[1],  seq++, (U)target,
                (U)&initializer,      (U)stack, bytes, 2UL << 32};
    U info[8];
    if (__g_request(b[4], b[5], 2, (U)prep, 64, info, 64))
      return (void *)52;
    if (munmap(stack, bytes) != -1 || errno != EBUSY)
      return (void *)53;
    initializer = 0;
    U start[] = {prep[0], boot[1], seq++, info[0]};
    if (__g_request(b[4], b[5], 3, (U)start, 32, NULL, 0) != -3)
      return (void *)54;
    start[2] = seq++;
    if (__g_request(b[4], b[5], 4, (U)start, 32, NULL, 0) ||
        munmap(stack, bytes))
      return (void *)55;
  }
  U factory[] = {handle("rt.ports"), boot[1], seq++, 1};
  long port = __g_request(b[4], b[5], 1, (U)factory, 28, NULL, 0);
  if (port < 0x10000)
    return (void *)32;
  U offset = boot[5] - 4096 - 128 * 64;
  out = (U *)(boot[4] + offset);
  memset(out, 0, 96);
  U join[8] = {
      handle("rt.threads"), boot[1], seq++, (U)port, boot[3], offset, 96};
  U id = target_id;
  memcpy((char *)join + 52, &id, 8);
  if (__g_request(b[4], b[5], 6, (U)join, 60, NULL, 0))
    return (void *)33;
  U query[] = {(U)port, boot[1], join[2]};
  if (__g_request(b[4], b[5], 7, (U)query, 24, NULL, 0) != 2)
    return (void *)34;
  if (!arg)
    return NULL; // Leave an unacknowledged pending registration.
  release_target = 1;
  if ((U)arg == 2)
    return NULL; // Race departure against result publication.
  long state;
  do {
    state = __g_request(b[4], b[5], 7, (U)query, 24, NULL, 0);
  } while (state == 2);
  if (state != 3 || out[8] != (U)&target_result || out[9] || out[10] || out[11])
    return (void *)35;
  // Replaying the original join must return its receipt, never write twice.
  out[8] = 0x12345678;
  if (__g_request(b[4], b[5], 6, (U)join, 60, NULL, 0) || out[8] != 0x12345678)
    return (void *)36;
  U take[] = {(U)port, boot[1], seq++, 0, 0, 48}, event[8];
  if (__g_request(b[4], b[5], 1, (U)take, 48, event, 64) || !event[0] ||
      event[3] != join[2])
    return (void *)37;
  U ack[] = {(U)port, event[0]};
  if (__g_request(b[4], b[5], 3, (U)ack, 16, NULL, 0))
    return (void *)38;
  return NULL;
}
int main(void) {
  for (U i = 0; i < 16; i++) {
    U mode = i < 8 ? i % 2 : 2;
    U size = 256 * 1024;
    void *base = mmap(NULL, size, PROT_READ | PROT_WRITE,
                      MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    pthread_attr_t attr;
    pthread_t t, o;
    target_id = release_target = 0;
    if (base == MAP_FAILED || pthread_attr_init(&attr) ||
        pthread_attr_setstack(&attr, base, size) ||
        pthread_create(&t, &attr, target, &target_result))
      return 40;
    pthread_attr_destroy(&attr);
    while (!target_id)
      sched_yield();
    if (mprotect(base, size, PROT_NONE) != -1 || errno != EBUSY)
      return 41;
    if (munmap(base, size) != -1 || errno != EBUSY)
      return 42;
    void *r;
    if (pthread_create(&o, NULL, owner, (void *)mode) || pthread_join(o, &r))
      return 43;
    if (r)
      return (U)r;
    if (mode == 2 && out[8] && out[8] != (U)&target_result)
      return 47;
    if (!mode || (mode == 2 && !out[8])) {
      if (out[8])
        return 44;
      release_target = 1;
      if (pthread_join(t, &r) || r != &target_result || out[8])
        return 45;
    }
    if (munmap(base, size))
      return 46;
  }
  static const char msg[] =
      "native owner-first=4 target-first=4 race=8 replay=once stack=retired\n";
  return write(1, msg, sizeof msg - 1) != sizeof msg - 1;
}
