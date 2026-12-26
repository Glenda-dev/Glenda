#ifndef GLENDA_FORK_H
#define GLENDA_FORK_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
enum glenda_fork_category {
  GLENDA_FORK_COPY = 1,
  GLENDA_FORK_REBUILD = 2,
  GLENDA_FORK_SHARED = 3,
  GLENDA_FORK_DENY = 4
};
int glenda_fork_register(void *, size_t, uint32_t, uint32_t, uint64_t *);
int glenda_fork_unregister(uint64_t);
#ifdef __cplusplus
}
#endif
#endif
