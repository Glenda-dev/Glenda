// Reserve .tbss without bloating the shared root. With three live threads
// the DTV expansion cannot fit inside the native 160 MiB mmap range.
static _Thread_local unsigned char block[64u << 20];
void *glenda_too_large(void) { return block; }
__attribute__((constructor)) static void unreachable(void) { __builtin_trap(); }
