// Compile the unchanged SMP workload and identify the library actually loaded.
#define main run_threads
#include "threads.c"
#undef main
#include <string.h>

extern const char *gnu_get_libc_version(void);

int main(void) {
    const char *version = gnu_get_libc_version();
    char line[64] = "SMP_GLIBC version=";
    size_t n = strlen(line), size = strlen(version);
    if (!size || size >= sizeof(line)-n)
        return 11;
    memcpy(line+n, version, size);
    n += size;
    line[n++] = '\n';
    if (write(1, line, n) != (ssize_t)n)
        return 12;
    return run_threads();
}
