// The cold end of the approved 64 KiB stack is unused at first entry.
// Mark only below the leaf's current SP, leaving a 256-byte margin.
// First modified byte is an observed write depth, not an SP bound.
static uintptr_t resident_base, resident_end;
extern uint64_t __tls[];

static __attribute__((noinline)) int resident_start(uintptr_t top) {
  uintptr_t sp;
  __asm__ volatile("mov %0, sp" : "=r"(sp));
  if (resident_base || top < 65536 || sp > top || (sp & 15) ||
      sp <= top - 65536 + 4096 || __tls[3])
    return -151;
  resident_base = top - 65536;
  resident_end = sp - 256;
  __tls[3] = top ^ 0x544c534bULL;
  for (uintptr_t p = resident_base; p < resident_end; ++p)
    *(volatile unsigned char *)p = (unsigned char)(p ^ 0xa5);
  return 0;
}

static int resident_check(uintptr_t top) {
  if (top != resident_base + 65536 || __tls[3] != (top ^ 0x544c534bULL))
    return -152;
  for (uintptr_t p = resident_base; p < resident_base + 256; ++p)
    if (*(const volatile unsigned char *)p != (unsigned char)(p ^ 0xa5))
      return -153;
  return 0;
}

static int resident_report(uint64_t *frame) {
  static char message[] = LABEL "DualQ drained\n" LABEL
      "resident guard=256 tls=1 write_depth=00000\n";
  uintptr_t p = resident_base + 256;
  while (p < resident_end &&
         *(const volatile unsigned char *)p == (unsigned char)(p ^ 0xa5))
    ++p;
  if (p == resident_end || resident_check(frame[15]))
    return -154;
  unsigned depth = frame[15] - p;
  for (unsigned i = 0; i < 5; ++i) {
    message[sizeof(message) - 3 - i] = '0' + depth % 10;
    depth /= 10;
  }
  return console(frame, message);
}
