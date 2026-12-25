#pragma once
#include <errno.h>
void report(const char *line);
_Noreturn void fail(const char *step, int code);
void close_fd(int fd);
void test_network(void);
void test_dns(void);
#define EXPECT(step, expression)                                               \
  do {                                                                         \
    errno = 0;                                                                 \
    if (!(expression))                                                         \
      fail(step, errno);                                                       \
  } while (0)
