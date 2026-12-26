// Test peer only. Relink the interpreter with this implementation of Invoke
// and no platform trap object. Unknown requests fail instead of falling back.
#include "fixture.h"
#define RX ((U *)0x20000)
#define TX ((U *)0x24000)
#define BIND ((U *)0x28000)
#define IMAGES ((U *)0x29000)
#define OBJECT ((U *)0x29040)
#define PROFILE (*(U *)0x29080)
#ifndef PEER
_Noreturn void setup(void) {
  RX[0] = 0x131525147;
  RX[1] = 256UL | (4UL << 32) | (12UL << 40) | ((U)MACHINE << 48);
  RX[2] = 4096;
  RX[3] = 55;
  RX[5] = (U)TX;
  RX[6] = (U)RX;
  RX[7] = RX[36] = 9;
  RX[24] = 1;
  RX[32] = 0x131545347;
  RX[33] = 10;
  RX[34] = 11;
  BIND[0] = 0x131425547;
  BIND[1] = 64;
  BIND[2] = BIND[3] = 1;
  BIND[4] = 17;
  BIND[5] = (U)RX;
  BIND[6] = 55;
  BIND[7] = 1;
  extern void enter(U, U, U, U);
  enter(0x50000, *(U *)0x29088, 17, (U)RX);
  finish(71);
}
#else
static int same(const Byte *bytes, const char *expected, U size) {
  for (U i = 0; i < size; i++)
    if (bytes[i] != (Byte)expected[i])
      return 0;
  return 1;
}
void glenda_invoke(U h, U m, U a, U b, U c, U d, U *v) {
  static U allocations = 0x6000000;
  static int seen, loading;
  if (h != 10 || a != 55 || c > 1 || d)
    finish(72);
  if (m == 0x511 && !c && RX[16] == b) {
    RX[9] = v[1] = v[2] = b;
    return;
  }
  if (m != 0x510 || c != 1 || RX[8] != b || RX[9] != b)
    finish(73);
  U *sq = TX + 256 + (b & 15) * 16, *cq = RX + 256 + (b & 15) * 16;
  for (int i = 0; i < 16; i++)
    cq[i] = 0;
  cq[0] = cq[4] = b + 1;
  cq[6] = 55;
  U dest = sq[8], op = (unsigned)sq[5], len = sq[5] >> 32;
  if (sq[0] != 17 || sq[1] != b + 1 || sq[3] || sq[4] || len > 64)
    finish(74);
  if (dest == 1 && op == 1 && len == 8) {
    for (int i = 0; i < 8; i++)
      cq[8 + i] = IMAGES[i];
    cq[5] = 64;
  } else if (dest == 1 && op == 2 && len == 32 && sq[11] == 1 && loading == 0) {
    cq[3] = 7;
    loading++;
  } else if (dest == 1 && op == 3 && len == 52 && sq[11] == 7 && loading == 1) {
    if ((unsigned)sq[12] != 11 || ((sq[12] >> 32) | (sq[13] << 32)) != 7 ||
        ((sq[13] >> 32) | (sq[14] << 32)) != 0xfff000 ||
        !same((Byte *)0x4fff000, "libprobe.so", 11))
      finish(75);
    cq[5] = 64;
    for (int i = 0; i < 8; i++)
      cq[8 + i] = OBJECT[i];
    loading++;
  } else if (dest == 1 && op == 4 && len == 32 && sq[11] == 7 && loading == 2) {
    cq[3] = 1;
    loading++;
  } else if (dest == 2 && op == 1 && len == 8) {
    cq[8] = cq[9] = 1;
    cq[12] = (U)BIND;
    cq[13] = 0x3810000;
    cq[5] = 64;
  } else if (PROFILE==2 && dest == 3 && op == 1 && len==12) {
    cq[3]=1;
  } else if (dest == 3 && op == 11 && len == 12 && sq[9] < 4)
    cq[3] = 1000;
  else if (dest == 4 && op == 15 && len == 28 && sq[10] == 16) {
    for (int i = 0; i < 16; i++)
      ((Byte *)sq[9])[i] = i;
    cq[3] = 16;
  } else if (PROFILE == 3 && dest==5 && op==3 && len==40) {
    const Byte *name=(Byte *)((sq[9]>>32)|(sq[10]<<32));
    if ((unsigned)sq[9]!=0xffffff9c || !same(name,"/etc/issue",11)) finish(80);
    cq[3]=7;
  } else if (PROFILE==3 && dest==5 && op==1 && len==28 && (unsigned)sq[9]==7) {
    Byte *ptr=(Byte *)((sq[9]>>32)|(sq[10]<<32));
    if (((sq[10]>>32)|(sq[11]<<32))!=5) finish(81);
    for (int i=0;i<5;i++) ptr[i]="issue"[i];
    cq[3]=5;
  } else if (PROFILE==3 && dest==5 && op==4 && len==12 && sq[9]==7) {
    cq[3]=0;
  } else if (dest == 5 && op == 2 && len == 28) {
    const Byte *ptr = (Byte *)((sq[9] >> 32) | (sq[10] << 32));
    U count = (sq[10] >> 32) | (sq[11] << 32);
    if (!seen) {
      const char *msg = PROFILE==3 ? "issue" : PROFILE==2 ? "Glenda-42" : PROFILE ? "nginx version: nginx/1.30.9"
                                   : "Glenda native musl TLS ok";
      U n = PROFILE==3 ? 5 : PROFILE==2 ? 9 : PROFILE ? 27 : 25;
      if (count < n || !same(ptr, msg, n))
        finish(76);
      seen = 1;
    }
    cq[3] = count;
  } else if (dest == 6 && op == 1 && len == 44) {
    U n = sq[10], flags = sq[11] >> 32;
    if (sq[9] || !(flags & 32) || n > 0x7000000 - allocations)
      cq[2] = 13;
    else {
      cq[3] = allocations;
      allocations += (n + 16383) & -16384UL;
    }
  } else if (dest == 6 && op == 2 && len == 28 && sq[11] == 1) {
    // Validate RELRO intent only. This process cannot verify core page
    // permissions.
    if (!sq[9] || !sq[10])
      finish(77);
  } else if (dest == 3 && op == 5 && len == 16) {
    if ((unsigned)sq[9])
      finish((unsigned)sq[9]);
    finish(seen && (PROFILE || loading == 3) ? 0 : 78);
  } else
    cq[2] = 38;
  RX[8] = RX[16] = v[2] = b + 1;
  v[1] = 1;
}
#endif
