#include "fixture.h"

static _Alignas(16384) U rx[2048], tx[2048];
static Byte heap[4096];
static struct {
  U words[11];
  char names[27];
} boot = {{0x31414e47, 1, 0, 7, (U)heap, 4096, 0, 1, 88UL | (5UL << 32),
           94UL | (20UL << 32), 42},
          "input\0glenda.fs.File@1.0.0"};

_Noreturn void setup(void) {
  rx[0] = 0x131525147;
  rx[1] = 256UL | (4UL << 32) | (14UL << 40) | ((U)MACHINE << 48);
  rx[2] = 16384;
  rx[3] = 55;
  rx[5] = (U)tx;
  rx[6] = (U)rx;
  rx[7] = rx[36] = 9;
  rx[24] = 1;
  rx[32] = 0x131545347;
  rx[33] = 10;
  rx[34] = 11;
  extern void enter(U, U, U, U);
  enter((U)&boot, 115, 17, (U)rx);
  finish(12);
}

void glenda_invoke(U h, U m, U a, U b, U c, U d, U *out) {
  static int state;
  if (d)
    finish(13);
  if (m == 0x526 && h == 10)
    finish(a ? a : (state == 3 ? 0 : 14));
  if (m == 0x407 && h == 11 && state == 0) {
    state++;
    out[1] = 100;
  } else if (m == 0x510 && h == 10 && a == 55 && !b && c == 1 && state == 1) {
    const U expected[16] = {17,
                            1,
                            0,
                            0,
                            0,
                            1UL | (36UL << 32),
                            0,
                            0,
                            42,
                            8192,
                            4096UL | (7UL << 32)};
    for (int i = 0; i < 16; i++)
      if (tx[256 + i] != expected[i])
        finish(20 + i);
    heap[0] = 0x47;
    heap[4095] = 0x41;
    rx[256] = rx[260] = 1;
    rx[259] = 4096;
    rx[262] = 55;
    rx[8] = rx[16] = out[1] = out[2] = 1;
    state++;
  } else if (m == 0x511 && h == 10 && a == 55 && b == 1 && !c && state == 2) {
    rx[9] = out[1] = out[2] = 1;
    state++;
  } else
    finish(15);
}
