// This translation unit and the call site inserted after __stdio_read's
// read are private to the fault-injection libc. No second pipe read.
#include <stdio.h>
static FILE *cut_file;
static unsigned char *cut_out;
static unsigned cut_step;
void glenda_arm_stdio(FILE *file, unsigned char *buf) {
  cut_file = file;
  cut_out = buf;
}

hidden void glenda_test_stdio(FILE *file, unsigned char *buf, unsigned char *stored,
                              long count) {
  if (file != cut_file || !cut_file) return;
  if (count != 100 || buf != cut_out || cut_step) __builtin_trap();
  pthread_t td = __pthread_self();
  const volatile U *binding = td->g_binding;
  if (binding[3] != 1 || td->g_tid != claim_tid) __builtin_trap();
  for (int i = 0; i < 100; i++)
    if (stored[i] != (i + 19) % 251 || cut_out[i] != 0xa5) __builtin_trap();
  static const char held[] = "GLENDA:LIBC fread saved 100 user 0\n";
  write(1, held, sizeof held - 1);
  while (binding[3] == 1)
    if (__g_checkpoint((U)binding, claim_tid)) __builtin_trap();
  if (binding[3] != 2 || __pthread_self() != td) __builtin_trap();
  for (int i = 0; i < 100; i++)
    if (stored[i] != (i + 19) % 251 || cut_out[i] != 0xa5) __builtin_trap();
  cut_step++;
}

static void consume_stdio(void) {
  if (!cut_file || fread(cut_out, 1, 1, cut_file) != 1 || cut_step != 1 ||
      *cut_out != 19 || cut_out[1] != 0xa5 ||
      fread(cut_out + 1, 1, 99, cut_file) != 99) __builtin_trap();
  cut_file = 0;
}
