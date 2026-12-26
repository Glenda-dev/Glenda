// Dynamic native probe. Keep the first write independent of stdio buffering.
#include <dlfcn.h>
#include <string.h>
#include <unistd.h>

static _Thread_local unsigned cookie = 0x474e4131;
static unsigned initialized;
__attribute__((constructor)) static void setup(void) { initialized++; }

int main(int argc, char **argv) {
  if (argc != 1 || strcmp(argv[0], "native-start") || argv[1])
    return 10;
  if (initialized != 1 || cookie != 0x474e4131)
    return 11;
  argv[0][0] = 'N';
  if (argv[0][0] != 'N')
    return 12;
  static const char msg[] = "Glenda native musl TLS ok\n";
  if (write(1, msg, sizeof msg - 1) != sizeof msg - 1)
    return 13;
#ifdef CHECK_DLOPEN
  unsigned (*retained)(void) = 0;
  for (int i = 0; i < 2; i++) {
    void *lib = dlopen("libprobe.so", RTLD_NOW | RTLD_LOCAL);
    if (!lib)
      return 14;
    unsigned (*probe)(void) = dlsym(lib, "glenda_probe");
    if (!probe || probe() != 1 || (retained && retained != probe))
      return 15;
    retained = probe;
    if (dlclose(lib) != 0 || retained() != 1)
      return 16;
  }
#endif
  return 0;
}
