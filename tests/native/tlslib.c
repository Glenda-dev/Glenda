static _Thread_local int value = 41;
static unsigned initialized;
__attribute__((constructor)) static void init(void) { initialized++; }
int *glenda_counter(void) { return initialized == 1 ? &value : 0; }
