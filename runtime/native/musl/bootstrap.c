// Construct the same private writable startup stack for both entry paths.
// The dynamic interpreter already has its bootstrap relative relocations.
#include <elf.h>
#include <stdint.h>
#include <string.h>
typedef unsigned long U;
hidden long __g_init(U, U, U, U, U *, U *, void *);
#ifdef GLENDA_STATIC
extern int main(int, char **, char **);
hidden int __libc_start_main(int (*)(int, char **, char **), int, char **,
                             void (*)(), void (*)(), void (*)());
#else
hidden void __dls2(unsigned char *, U *);
#endif
hidden void glenda_invoke(U, U, U, U, U, U, U *);
static _Noreturn void fail(U rx) {
  U result[3];
  glenda_invoke(((U *)rx)[33], 0x526, 126, 0, 0, 0, result);
  __builtin_trap();
}
#if defined(GLENDA_STATIC) && defined(__x86_64__)
__asm__(".text\n.global _start\n_start:\ncall _dlstart_c\nud2");
#define _dlstart _dlstart_c
#elif defined(GLENDA_STATIC)
#define _dlstart _start
#elif defined(__x86_64__)
__asm__(".text\n.global _dlstart\n_dlstart:\ncall _dlstart_c\nud2");
#define _dlstart _dlstart_c
#endif
_Noreturn void _dlstart(U base, U len, U proxy, U rx) {
  U images[8], creds[4], random[2];
  if (!base || base % 8 || len < 64 || len > UINT32_MAX || len > ~base || !rx ||
      rx % 64 || __g_init(base, len, proxy, rx, images, creds, random) < 0)
    fail(rx);
  unsigned *header = (void *)base;
  U argc = header[12], envc = header[13], size = (argc + envc + 34) * 8;
  if (size > 262144)
    fail(rx);
  unsigned *ref = header + 16;
  for (U i = 0; i < argc + envc * 2; i++)
    size += ref[2 * i + 1] + 1UL;
  if (size > 262144)
    fail(rx);
  U *stack = __builtin_alloca(size + 16);
  char *tail = (char *)(stack + argc + envc + 34);
  U *p = stack;
  *p++ = argc;
  for (U i = 0; i < argc + envc; i++) {
    if (i == argc)
      *p++ = 0;
    *p++ = (U)tail;
    if (i >= argc) {
      memcpy(tail, (void *)(base + ref[0]), ref[1]);
      tail += ref[1];
      *tail++ = '=';
      ref += 2;
    }
    memcpy(tail, (void *)(base + ref[0]), ref[1] + 1UL);
    tail += ref[1] + 1UL;
    ref += 2;
  }
  if (!envc)
    *p++ = 0;
  *p++ = 0;
  U aux[] = {AT_PHDR,   images[2],
             AT_PHENT,  sizeof(Elf64_Phdr),
             AT_PHNUM,  (unsigned)images[6],
             AT_BASE,   images[4],
             AT_ENTRY,  images[3],
             AT_PAGESZ, 1UL << ((unsigned char *)rx)[13],
             AT_UID,    creds[0],
             AT_EUID,   creds[1],
             AT_GID,    creds[2],
             AT_EGID,   creds[3],
             AT_RANDOM, (U)random,
             AT_EXECFN, stack[1],
             AT_NULL,   0};
  memcpy(p, aux, sizeof aux);
#ifdef GLENDA_STATIC
  if (images[1] || !images[2] || images[4] || images[5] || images[6] >> 32)
    fail(rx);
  __libc_start_main(main, (int)argc, (char **)(stack + 1), 0, 0, 0);
#else
  __dls2((void *)images[4], stack);
#endif
  fail(rx);
}
