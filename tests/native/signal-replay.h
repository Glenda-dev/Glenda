// This replacement for the test DSO's send tail replays the identical
// authenticated take. The handler receives only the reconciled copy.
static long observe_take(U proxy, U rx, unsigned method, U *buf, U length,
                         void *result, U size) {
  static U previous;
  if (buf[0] != lookup("rt.signals") || method != 2)
    return __g_request(proxy, rx, method, (U)buf, length, result, size);
  U discarded[4];
  if (size != sizeof discarded || length != 24 ||
      __g_request(proxy, rx, method, (U)buf, length, discarded, size) ||
      discarded[0] <= previous ||
      __g_request(proxy, rx, method, (U)buf, length, result, size) ||
      memcmp(result, discarded, size))
    __builtin_trap();
  previous = discarded[0];
  char row[] = "GLENDA:SIGNAL replay serial=0000000000000000\n";
  for (int i = 0; i < 16; ++i)
    row[sizeof row - 3 - i] = "0123456789abcdef"[(previous >> (4 * i)) & 15];
  extern long write(int, const void *, unsigned long);
  if (write(1, row, sizeof row - 1) != sizeof row - 1)
    __builtin_trap();
  return 0;
}
