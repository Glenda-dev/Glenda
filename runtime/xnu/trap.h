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

static uint64_t next_activity_id = 1;

static kern_return_t machine_trap(arm_saved_state64_t *regs) {
  if (regs->x[16] == (uint64_t)-43) {
    // No external task target is admitted. Check the entire copyout slot
    // before XNU advances the instance-local activity counter.
    if (regs->x[0] || regs->x[1] > 0x7fffffff)
      return KERN_INVALID_ARGUMENT;
    volatile uint64_t *slot = resolve(current_thread(), regs->x[2]);
    if (!slot)
      return KERN_INVALID_ADDRESS;
    struct mach_generate_activity_id_args args = {
        .target = MACH_PORT_NULL, .count = (int)regs->x[1],
        .activity_id = regs->x[2]};
    kern_return_t result = mach_generate_activity_id(&args);
    if (result == KERN_SUCCESS) {
      if (*slot != next_activity_id)
        return KERN_FAILURE;
      next_activity_id += args.count;
    }
    return regs->x[0] = result;
  }
  if (regs->x[16] != (uint64_t)-89)
    return KERN_NOT_SUPPORTED;
  struct mach_timebase_info_trap_args args = {.info = regs->x[0]};
  if (!resolve(current_thread(), args.info))
    return KERN_INVALID_ADDRESS;
  return regs->x[0] = mach_timebase_info_trap(&args);
}

// Validate invalid counts in XNU itself. No disallowed target or user
// buffer reaches the counter increment. The next successful trap checks
// the expected sequence independently of the upstream counter.
static bool activity_probe(arm_saved_state64_t *regs, volatile uint64_t *slot) {
  uint64_t before = *slot;
  regs->x[16] = (uint64_t)-43;
  regs->x[0] = 1;
  regs->x[1] = 1;
  regs->x[2] = regs->sp + 8;
  if (machine_trap(regs) != KERN_INVALID_ARGUMENT)
    return false;
  regs->x[0] = 0;
  regs->x[2] = stack_top;
  if (machine_trap(regs) != KERN_INVALID_ADDRESS)
    return false;
  regs->x[2] = regs->sp + 8;
  for (unsigned count = 0; count <= 17; count += 17) {
    regs->x[0] = 0;
    regs->x[1] = count;
    if (machine_trap(regs) != KERN_INVALID_ARGUMENT || *slot != before)
      return false;
  }
  regs->x[0] = 0;
  regs->x[1] = 1;
  return machine_trap(regs) == KERN_SUCCESS && *slot + 1 == next_activity_id;
}
