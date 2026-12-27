// Exercise reuse of the same executable and data virtual addresses.
// All workers release their generation before the publisher removes it.
#define _GNU_SOURCE
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/mman.h>
#include <unistd.h>

enum { page_size = 4096, workers = 8, generations = 8, samples = 120000 };
static atomic_uint epoch;
static atomic_uint done[workers];
static uint32_t *code;

static void *reader(void *arg) {
    unsigned long me = (uintptr_t)arg;
    for (unsigned g = 1; g <= generations; ++g) {
        while (atomic_load_explicit(&epoch, memory_order_acquire) != g)
            __asm__ volatile("" ::: "memory");
        unsigned (*call)(void) = (void *)code;
        volatile uint32_t *data = code + page_size / sizeof(uint32_t);
        for (unsigned j = 0; j < samples; ++j)
            if (call() != g || *data != (0xabc00000u | g))
                _exit(10);
        atomic_store_explicit(&done[me], g, memory_order_release);
    }
    return NULL;
}

static void *pages(void *address) {
    void *p = mmap(address, 2 * page_size, PROT_READ | PROT_WRITE,
                   MAP_ANONYMOUS | MAP_PRIVATE | (address ? MAP_FIXED : 0), -1, 0);
    if (p == MAP_FAILED || (address && address != p))
        _exit(11);
    return p;
}

int main(void) {
    pthread_t readers[workers];
    code = pages(NULL);
    for (uintptr_t i = 0; i < workers; ++i)
        if (pthread_create(&readers[i], NULL, reader, (void *)i))
            return 1;
    for (unsigned g = 1; g <= generations; ++g) {
        if (g > 1) {
            if (munmap(code, 2 * page_size))
                return 2;
            // Retain intervening allocations with different contents.
            // A stale mapping must never observe the intervening token.
            volatile uint32_t *other = pages(NULL);
            if (other == code)
                return 3;
            other[0] = other[page_size / sizeof(uint32_t)] = 0xfeed0000u | g;
            pages(code);
        }
#if defined(__riscv) && __riscv_xlen == 64
        code[0] = 0x00000513u | (g << 20); // addi a0, zero, g
        code[1] = 0x00008067u;              // jalr zero, ra, 0
#elif defined(__loongarch64)
        code[0] = 0x02800004u | (g << 10); // addi.w a0, zero, g
        code[1] = 0x4c000020u;             // jirl zero, ra, 0
#elif defined(__aarch64__)
        code[0] = 0x52800000u | (g << 5); // mov w0, #g
        code[1] = 0xd65f03c0u;            // ret
#elif defined(__x86_64__)
        code[0] = 0xb8u | (g << 8); // mov eax, immediate
        code[1] = 0xc300u;          // high byte of immediate, ret
#else
#error Unsupported remap instruction set
#endif
        code[page_size / sizeof(uint32_t)] = 0xabc00000u | g;
        if (mprotect(code, page_size, PROT_READ | PROT_EXEC) ||
            mprotect((char *)code + page_size, page_size, PROT_READ))
            return 4;
        atomic_store_explicit(&epoch, g, memory_order_release);
        for (unsigned i = 0; i < workers; ++i)
            while (atomic_load_explicit(&done[i], memory_order_acquire) != g)
                __asm__ volatile("" ::: "memory");
    }
    for (unsigned i = 0; i < workers; ++i)
        if (pthread_join(readers[i], NULL))
            return 5;
    const char result[] = "SMP_REMAP workers=8 generations=8 samples=120000\n";
    return write(1, result, sizeof(result)-1) != sizeof(result)-1;
}
