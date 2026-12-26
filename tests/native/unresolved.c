// Even RTLD_LAZY must resolve this strong reference before constructors run.
extern int glenda_no_definition(void);
int glenda_unresolved(void) { return glenda_no_definition(); }
__attribute__((constructor)) static void unreachable(void) { __builtin_trap(); }
