// Single admitted EL0 test thread in task A. The supervisor takes and
// completes the fault. This carrier consumes only its saved user fields.
// workSeq belongs to the original receiver, including action 3 teardown.
static uint64_t svc_previous, svc_pc;
static unsigned svc_stage;
static uint64_t svc_reply;

static int user_fault(uint64_t *frame) {
  thread_t th = carrier_tasks[0].thread;
  uint64_t *stack = (uint64_t *)resolve(th, stack_va);
  uint64_t *tls = (uint64_t *)resolve(th, tls_va);
  if (!stack || !tls || !on_carrier_stack() || initialized != 3 ||
      cpu.active_thread != boot_thread || th->map != carrier_tasks[0].task->map)
    return -41;
  if (!svc_stage) {
    // The EL0 program has no authority over carrier state. Hand it only
    // zeroed user pages. Rebuild the internal continuation after unmapping.
    __builtin_memset(stack, 0, page_bytes);
    __builtin_memset(tls, 0, page_bytes);
    // Give the host an interval for forced interruption and resumption
    // before these pages are mapped. Never touch the physical carrier SP,
    // its TLS or host timers. This loop is enabled only for the EL0 probe.
    for (unsigned pass = 0; pass < 4096; ++pass)
      for (unsigned i = 0; i < page_bytes / sizeof(uint64_t); ++i)
        if (((volatile uint64_t *)stack)[i] || ((volatile uint64_t *)tls)[i])
          return -46;
    frame[0] = (uintptr_t)stack;
    frame[1] = stack_va;
    frame[2] = (uintptr_t)tls;
    frame[3] = tls_va;
    svc_stage = 1;
    return 0x101;
  }
  if (svc_stage == 5 && frame[0] == 0x103) {
    __builtin_memset(stack, 0, page_bytes);
    __builtin_memset(tls, 0, page_bytes);
    stack[510] = thread_tid(th);
    tls[0] = carrier_tasks[0].saved_tls;
    svc_stage = 6;
    return 0;
  }
  if (svc_stage > 4 || frame[0] != 0x101 || frame[4] != stack_top - 16 ||
      frame[5] < 0x400000 || frame[5] >= tls_va || frame[5] <= svc_pc ||
      (frame[5] & 3) || frame[6] <= svc_previous)
    return -42;
  svc_pc = frame[5];
  svc_previous = frame[6];
  if (svc_stage <= 3) {
    arm_saved_state64_t regs = {0};
    regs.pc = frame[5];
    regs.sp = frame[4];
    regs.x[16] = frame[1];
    regs.x[0] = frame[2];
    regs.x[1] = frame[3];
    regs.x[2] = frame[7];
    if (svc_stage == 1) {
      if (regs.x[16] != (uint64_t)-89 || regs.x[0] != stack_top - 24)
        return -43;
    } else if (regs.x[16] != (uint64_t)-43 || regs.x[0] ||
               regs.x[1] != 4 - svc_stage ||
               regs.x[2] != stack_top - 8 * (svc_stage + 2) ||
               stack[510 - svc_stage] || stack[509] != svc_reply)
      return -47;
    BootCpuData.cpu_active_thread = cpu.active_thread = th;
    kern_return_t kr = machine_trap(&regs);
    BootCpuData.cpu_active_thread = cpu.active_thread = boot_thread;
    if (kr != KERN_SUCCESS || regs.x[0])
      return -44;
    if (svc_stage == 1) {
      svc_reply = stack[509];
      if (!svc_reply || (uint64_t)(uint32_t)svc_reply * frequency !=
                            (svc_reply >> 32) * 1000000000)
        return -44;
    } else if (stack[510 - svc_stage] != (svc_stage == 2 ? 1 : 3))
      return -48;
    frame[0] = 2;
    frame[1] = regs.x[0];
    frame[2] = frame[3];
  } else {
    if (frame[1] || frame[2] || frame[3] != 3 || stack[507] != 3 ||
        stack[508] != 1 || stack[509] != svc_reply)
      return -45;
    frame[0] = 3;
    frame[1] = frame[2] = 0;
  }
  frame[3] = svc_previous;
  ++svc_stage;
  return 0x102;
}

int glenda_xnu_user_fault(uint64_t *frame) {
  if (__atomic_test_and_set(&owned, __ATOMIC_ACQUIRE))
    return -40;
  int result = user_fault(frame);
  if (lock_depth)
    __builtin_trap();
  __atomic_clear(&owned, __ATOMIC_RELEASE);
  return result;
}
