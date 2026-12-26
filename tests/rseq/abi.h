/* Little-endian Linux rseq abort signatures, shared by C and assembly. */
#if defined(__x86_64__)
#define SIG 0x53053053
#define SAVED_PC(mc) ((mc).gregs[REG_RIP])
#elif defined(__aarch64__)
#define SIG 0xd428bc00
#define SAVED_PC(mc) ((mc).pc)
#elif defined(__riscv)
#define SIG 0xf1401073
#define SAVED_PC(mc) ((mc).__gregs[REG_PC])
#elif defined(__loongarch__)
#define SIG 0x002a0010
#define SAVED_PC(mc) ((mc).__pc)
#else
#error unsupported rseq target
#endif
