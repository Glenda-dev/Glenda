// The loader must retain this constructor and state across dlclose.
static unsigned once;
__attribute__((constructor)) static void setup(void) { once++; }
unsigned glenda_probe(void) { return once; }
