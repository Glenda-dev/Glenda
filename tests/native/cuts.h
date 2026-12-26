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
  if (record && !strcmp(name, "rt.threads") && method == 4)
    bit = 256;
  unsigned direction = 0;
  if (!record && !strcmp(name, "unix.socket") && method == 11 && len == 28) {
    memcpy(&direction, (char *)buf + 24, 4);
    if (direction > 1)
      __builtin_trap();
    bit = 512u << direction;
  }
  if ((cut == 6 && bit == 16) || (cut == 8 && bit == 512) ||
      (cut == 10 && bit == 1024)) {
    reached |= bit;
    return -EINTR;
  }
  int install = !record && method == 32 && !strcmp(name, "unix.process");
  if ((cut == 1 && bit == 2) || (cut == 4 && install)) {
    reached |= install ? 128 : bit;
    return -EINTR;
  }
  if (cut == 12 && bit == 16) {
    // Simulate a pre-admission interruption using the same before hook as
    // the single-node trial. Keep the exact serialized request for retry.
    cut = 6;
    long interrupted = disrupt(proxy, rx, name, method, buf, len, result, size, record);
    cut = 12;
    if (interrupted != -EINTR)
      __builtin_trap();
  }
  long first = __g_request(proxy, rx, method, (U)buf, len, result, size);
  if (first < 0)
    return first;
  if ((cut == 2 && bit == 2) || (cut == 5 && install)) {
    reached |= install ? 128 : bit;
    return -EIO;
  }
  if ((cut == 9 && bit == 512) || (cut == 11 && bit == 1024)) {
    reached |= bit;
    return -EIO;
  }
  if ((cut == 3 && bit) || ((cut == 7 || cut == 12) && bit == 16)) {
    U copy[8] = {0};
    if (size > sizeof copy)
      __builtin_trap();
    // Only the second reply reaches the caller. The previous one is an
    // oracle for the test, never a fallback if reconciliation fails.
    long replay = __g_request(proxy, rx, method, (U)buf, len, copy, size);
    if (first != replay || (size && memcmp(copy, result, size)))
      __builtin_trap();
    // Reject the recovered prepared binding before publishing the thread.
    // The original adapter must abandon this exact reservation.
    if (cut == 7) {
      if (size != 64 || !copy[0] || !copy[5])
        __builtin_trap();
      copy[5] = 0;
    }
    if (size)
      memcpy(result, copy, size);
    if (cut == 12) {
      extern long write(int, const void *, unsigned long);
      char tag[] = "GLENDA:CUT TLS pre=EINTR post=reconciled tid=0\n";
      if (size != 64 || copy[0] < 1 || copy[0] > 9 || !copy[5])
        __builtin_trap();
      tag[sizeof tag - 3] += copy[0];
      if (write(2, tag, sizeof tag - 1) != sizeof tag - 1)
        __builtin_trap();
    }
    reached |= bit;
    return replay;
  }
  if (cut && bit)
    reached |= bit;
  return first;
}
