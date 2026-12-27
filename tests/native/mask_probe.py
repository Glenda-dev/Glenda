"""Test-only observation of the active mask and post-publication signal."""
from pathlib import Path
import sys

p = Path(sys.argv[1])
s = p.read_text()
hook = "  long rc = wait_invoke(registration, req, size, 0, 0);"
resume = "  U take[] = {port, epoch, next_op(), 0, 0, 48}, event[8];"
if s.count(hook) != 1 or s.count(resume) != 1:
    raise ValueError(p)
s = s.replace(hook, hook + """
  if (levels.mask && !rc && inject_mask) {
    inject_mask = 0;
    if (method != 3 || pthread_kill(td, SIGUSR2))
      __builtin_trap();
  }
  if (levels.mask && !rc && !levels.timed)
    check_mask(1);
""")
s = s.replace(resume, """  if (levels.mask && !levels.timed)
    check_mask(2);
""" + resume)
p.write_text("""
static int injections[64], marks[64];
#define inject_mask injections[__pthread_self()->g_tid - 1]
#define mask_state marks[__pthread_self()->g_tid - 1]
void glenda_mask_inject(void) { inject_mask = 1; }
int glenda_mask_state(void) { return mask_state; }
static void check_mask(int stage) {
  U current = 0;
  if (__pthread_self()->g_binding[3] != stage ||
      __syscall(SYS_rt_sigprocmask, SIG_SETMASK, 0, &current, 8) ||
      current != (1UL << (SIGURG-1)) || mask_state & stage)
    __builtin_trap();
  mask_state |= stage;
}
""" + s)
