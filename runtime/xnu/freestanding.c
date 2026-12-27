#include <stddef.h>
void *memcpy(void *dst, const void *src, size_t n) {
  unsigned char *out = dst;
  const unsigned char *in = src;
  for (size_t i = 0; i < n; i++)
    out[i] = in[i];
  return dst;
}
__attribute__((noreturn)) void panic(const char *message, ...) {
  (void)message;
  __builtin_trap();
}
void *memset(void *dst, int byte, size_t n) {
  unsigned char *out = dst;
  for (size_t i = 0; i < n; i++)
    out[i] = byte;
  return dst;
}

size_t _strlcpy(char *dst, const char *src, size_t capacity) {
  size_t n = 0;
  while (src[n]) {
    if (n + 1 < capacity)
      dst[n] = src[n];
    n++;
  }
  if (capacity)
    dst[n < capacity ? n : capacity - 1] = 0;
  return n;
}

// Darwin ABI tag for stack blocks passed synchronously to zone_create_ext.
// No block storage escapes this frame and no ObjC runtime is entered.
void *_NSConcreteStackBlock[32];
int flsll(unsigned long long value) {
  return value ? 64 - __builtin_clzll(value) : 0;
}

void *memmove(void *dst, const void *src, size_t n) {
  unsigned char *out = dst;
  const unsigned char *in = src;
  if ((size_t)out < (size_t)in) {
    for (size_t i = 0; i < n; ++i)
      out[i] = in[i];
  } else {
    while (n) {
      --n;
      out[n] = in[n];
    }
  }
  return dst;
}

#ifdef KHI_XNU_1_9
size_t strlen(const char *s) {
  size_t n = 0;
  while (s[n])
    ++n;
  return n;
}
#endif

int strcmp(const char *a, const char *b) {
  while (*a && *a == *b) {
    ++a;
    ++b;
  }
  return (unsigned char)*a - (unsigned char)*b;
}
