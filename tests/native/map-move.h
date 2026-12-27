// Application-only synchronization. Publish a pointer only once both
// translations exist. Do not access a released address.
#include <stdint.h>

static _Atomic unsigned map_phase;
static volatile unsigned *regions[3];

static volatile unsigned *fresh_page(void) {
  volatile unsigned *p = mmap(0, 4096, PROT_READ | PROT_WRITE,
                             MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK(p != MAP_FAILED && !p[0] && !p[1023]);
  return p;
}

static void extend_source(void) {
  for (unsigned i = 0; i < 3; i++) {
    regions[i] = fresh_page();
    regions[i][0] = 101 + i;
    regions[i][1023] = 201 + i;
  }
  CHECK(regions[0] + 1024 == regions[1] && regions[1] + 1024 == regions[2]);
  map_phase = 1;
  while (map_phase != 2)
    sched_yield();
  CHECK(regions[0][0] == 301 && regions[1][0] == 302 && regions[2][0] == 303);
  uintptr_t retired = (uintptr_t)regions[1];
  CHECK(munmap((void *)retired, 4096) == 0);
  // The old mapping is fully drained before the non-fixed hint is honored.
  // Never use a pointer to the old object after its lifetime has ended.
  volatile unsigned *replacement = mmap((void *)retired, 4096,
      PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  CHECK((uintptr_t)replacement == retired && !replacement[0] && !replacement[1023]);
  NOTE("maps same address fresh page");
  regions[1] = replacement;
  replacement[0] = 501;
  map_phase = 3;
  while (map_phase != 4)
    sched_yield();
  CHECK(replacement[1023] == 601 && regions[0][1023] == 201 && regions[2][1023] == 203);
  NOTE("maps neighbours intact");
}

static void extend_target(void) {
  while (map_phase != 1)
    sched_yield();
  for (unsigned i = 0; i < 3; ++i) {
    CHECK(regions[i][0] == 101 + i && regions[i][1023] == 201 + i);
    regions[i][0] = 301 + i;
  }
  map_phase = 2;
  while (map_phase != 3)
    sched_yield();
  CHECK(regions[0][0] == 301 && regions[2][0] == 303);
  CHECK(regions[1][0] == 501 && !regions[1][1023]);
  regions[1][1023] = 601;
  NOTE("maps joined sealed replaced");
  map_phase = 4;
}
