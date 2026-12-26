// Internal and hosted EL0 requests share this bounded trap dispatcher.
// The physical SVC vector, SIMD state and PAC keys remain with the host.
#include <mach/mach_traps.h>

static uint32_t frequency;
#include <sys/errno.h>
#undef copyout
int copyout(const void *src, user_addr_t dst, size_t len) {
  volatile uint64_t *word = resolve(current_thread(), dst);
  if (!word || len != sizeof(*word))
    return EFAULT;
  uint64_t value;
  __builtin_memcpy(&value, src, sizeof(value));
  *word = value;
  return 0;
}

static kern_return_t machine_trap(arm_saved_state64_t *regs) {
  if (regs->x[16] != (uint64_t)-89)
    return KERN_NOT_SUPPORTED;
  struct mach_timebase_info_trap_args args = {.info = regs->x[0]};
  if (!resolve(current_thread(), args.info))
    return KERN_INVALID_ADDRESS;
  return regs->x[0] = mach_timebase_info_trap(&args);
}
