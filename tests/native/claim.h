// Private adapter test, included after movable.h's wait_invoke. Arm a second
// interest set on existing eventfd descriptions without consuming counters.
#include <sys/epoll.h>
#include <unistd.h>

static U claim_tid;
static int claim_events[2], claim_ep, claim_stage;
void glenda_arm_claim(int first, int second) {
  claim_events[0] = first;
  claim_events[1] = second;
  claim_tid = __pthread_self()->g_tid;
  claim_stage = 1;
}
int glenda_claim_stage(void) { return claim_stage; }

static void save_batch(U ep, U output, U *take, U *ev, U *area) {
  pthread_t td = __pthread_self();
  if (claim_stage != 2 || td->g_tid != claim_tid || ep != (U)claim_ep)
    return;
  const volatile U *binding = td->g_binding;
  struct epoll_event untouched[2];
  memset(untouched, 0xa5, sizeof untouched);
  if (binding[3] != 1 || area[8] != 2 || area[9] || area[11] != 24 ||
      memcmp((void *)output, untouched, sizeof untouched))
    __builtin_trap();
  char image[56];
  memcpy(image, area + 8, sizeof image);
  while (binding[3] == 1) {
    if (__g_checkpoint((U)binding, claim_tid))
      __builtin_trap();
  }
  U replay[8];
  if (binding[3] != 2 || __pthread_self() != td ||
      wait_invoke(1, take, 48, replay, 64) || memcmp(replay, ev, 64) ||
      memcmp(image, area + 8, sizeof image) ||
      memcmp((void *)output, untouched, sizeof untouched))
    __builtin_trap();
  claim_stage = 3;
}

hidden void glenda_test_claim(int stream) {
  if (claim_stage != 1 || claim_tid != __pthread_self()->g_tid) return;
  int ep = epoll_create1(EPOLL_CLOEXEC);
  struct epoll_event in = {.events = EPOLLOUT};
  if (ep < 0 || epoll_ctl(ep, EPOLL_CTL_ADD, stream, &in)) __builtin_trap();
  const U cookie = 0x8f77abcd12340000UL;
  in.events = EPOLLIN | EPOLLONESHOT | EPOLLET;
  for (int i = 0; i < 2; i++) {
    in.data.u64 = cookie + i;
    if (epoll_ctl(ep, EPOLL_CTL_ADD, claim_events[i], &in)) __builtin_trap();
  }
  claim_ep = ep;
  claim_stage = 2;
  struct epoll_event out[2];
  memset(out, 0xa5, sizeof out);
  if (epoll_wait(ep, out, 2, -1) != 2 || claim_stage != 3 ||
      out[0].events != EPOLLIN || out[1].events != EPOLLIN ||
      (out[0].data.u64 & ~1UL) != cookie || (out[1].data.u64 & ~1UL) != cookie ||
      out[0].data.u64 == out[1].data.u64)
    __builtin_trap();
  if (epoll_ctl(ep, EPOLL_CTL_DEL, stream, 0) ||
      epoll_wait(ep, out, 2, 0) != 0)
    __builtin_trap();
  in.data.u64 = cookie + 2;
  if (epoll_ctl(ep, EPOLL_CTL_MOD, claim_events[0], &in) ||
      epoll_wait(ep, out, 2, 0) != 1 || out[0].data.u64 != cookie + 2 ||
      out[0].events != EPOLLIN || epoll_wait(ep, out, 2, 0) || close(ep))
    __builtin_trap();
  claim_stage = 4;
}
