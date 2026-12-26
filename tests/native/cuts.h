// Included only by the isolated test build of glenda.c. Normal sysroots
// never export the selector or alter the application-visible reply.
static _Atomic unsigned cut, reached;
unsigned glenda_test_cut(unsigned which) {
  cut = which;
  unsigned seen = reached;
  reached = 0;
  return seen;
}

static long disrupt(U proxy, U rx, const char *name, unsigned method, U *buf,
                    U len, void *result, U size, int record) {
  unsigned bit = 0;
  if (record && !strcmp(name, "rt.images") && method >= 2 && method <= 5)
    bit = 1u << (method - 2);
  if (record && !strcmp(name, "rt.threads") && (method == 2 || method == 3))
    bit = 1u << (method + 2);
  if (record && !strcmp(name, "rt.signals") && method == 2)
    bit = 64;
  int install = !record && method == 32 && !strcmp(name, "unix.process");
  if ((cut == 1 && bit == 2) || (cut == 4 && install)) {
    reached |= install ? 128 : bit;
    return -EINTR;
  }
  long first = __g_request(proxy, rx, method, (U)buf, len, result, size);
  if (first < 0)
    return first;
  if ((cut == 2 && bit == 2) || (cut == 5 && install)) {
    reached |= install ? 128 : bit;
    return -EIO;
  }
  if (cut == 3 && bit) {
    U copy[8] = {0};
    if (size > sizeof copy)
      __builtin_trap();
    // Only the second reply reaches the caller. The previous one is an
    // oracle for the test, never a fallback if reconciliation fails.
    long replay = __g_request(proxy, rx, method, (U)buf, len, copy, size);
    if (first != replay || (size && memcmp(copy, result, size)))
      __builtin_trap();
    if (size)
      memcpy(result, copy, size);
    reached |= bit;
    return replay;
  }
  if (cut && bit)
    reached |= bit;
  return first;
}
