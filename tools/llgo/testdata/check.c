// User-mode QEMU harness only. No part of this file enters a service slice.
typedef unsigned long Word;
extern Word glenda_entry(Word reason, Word mask);

int check(void) {
  if (glenda_entry(0, 1) || glenda_entry(1, 0) || glenda_entry(1, 40) != 4)
    return 1;
  for (Word i = 0; i < 64; ++i)
    if (glenda_entry(1, ~0UL << i) != i + 1)
      return 2;
  return 0;
}
