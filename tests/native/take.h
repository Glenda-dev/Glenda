// This test uses the same private port and Word/Ready area as movable_wait.
// The monotonic origin of the process clock can differ from this node's.
#include <sys/eventfd.h>
hidden long __g_monotonic(U, U);
static long take_now(void) {
  const volatile U *b = __pthread_self()->g_binding;
  return __g_monotonic(b[4], b[5]);
}

int glenda_take_race(int ep, unsigned *arm, int fd) {
  U id = __pthread_self()->g_tid;
  if (!id || id > 64 || !wait_base || !wait_ports[id-1]) return 1;
  U port = wait_ports[id-1], epoch = ((U *)boot)[1];
  U *area = (void *)(wait_base + (id-1)*4096);
  U seq = next_op();
  U req[] = {lookup("wait.ready"), epoch, seq, port, ((U *)boot)[3],
             (U)area - heap, 108 | ((U)ep << 32), 1};
  memset(area, 0, 108);
  area[3] = 12UL << 32;
  if (wait_invoke(3, req, 60, 0, 0)) return 2;
  long start = take_now();
  if (start < 0) return 3;
  U expired[] = {port, epoch, next_op(), 0, (U)start+2000000, 48};
  U event[8] = {0}, replay[8], query[] = {port, epoch, seq};
  if (wait_invoke(1, expired, 48, event, 64) != -8 || event[0] ||
      take_now() < (long)expired[4] || wait_invoke(7, query, 24, 0, 0) != 2)
    return 4;
  U take[] = {port, epoch, next_op(), 0, (U)start+5000000000UL, 48};
  if (arm)
    __atomic_store_n(arm, 1, __ATOMIC_RELEASE);
  else if (eventfd_write(fd, 1))
    return 9;
  if (wait_invoke(1, take, 48, event, 64) || !event[0] || event[1] != 1 ||
      event[2] != epoch || event[3] != seq || event[4] || event[5] != 2 ||
      event[6] != 1 || event[7] || area[8] != 1 || area[9] || area[10] || area[11] != 12 || (unsigned)area[12] != 1)
    return 5;
  if (wait_invoke(1, expired, 48, replay, 64) != -8 ||
      wait_invoke(1, take, 48, replay, 64) || memcmp(event, replay, 64))
    return 6;
  take[4]--;
  if (wait_invoke(1, take, 48, replay, 64) != -10) return 7;
  U ack[] = {port, event[0]};
  if (wait_invoke(3, ack, 16, 0, 0) || wait_invoke(3, ack, 16, 0, 0) ||
      wait_invoke(7, query, 24, 0, 0) != 4) return 8;
  return 0;
}
