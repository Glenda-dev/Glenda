// All guest state lives in the continuation or logical user pages.
// The carrier has no API for arbitrary vector restore, PAC keys, TPIDRRO or
// privileged exceptions. Fail before changing CPU ownership.
static __attribute__((noinline)) kern_return_t
admit_state(struct carrier_task *t, const arm_context_t *state, uint64_t tls,
            uintptr_t physical_sp) {
  thread_t th = t->thread;
  const arm_saved_state64_t *regs = &state->ss.ss_64;
  if (physical_sp < carrier_top - 65536 || physical_sp > carrier_top ||
      (physical_sp & 15) || th->kernel_stack || regs->sp != stack_top - 16 ||
      tls != tls_va || get_threadtask(th) != t->task ||
      th->machine.upcb != &t->context.ss || th->machine.uNeon != &t->context.ns)
    return KERN_INVALID_ADDRESS;
  volatile uint64_t *stack = resolve(th, regs->sp);
  volatile uint64_t *local = resolve(th, tls);
  if (!stack || !local || *stack != thread_tid(th) || *local != t->saved_tls)
    return KERN_PROTECTION_FAILURE;
  if (state->ss.ash.flavor != ARM_SAVED_STATE64 ||
      state->ss.ash.count != ARM_SAVED_STATE64_COUNT ||
      state->ns.nsh.flavor != ARM_NEON_SAVED_STATE64 ||
      state->ns.nsh.count != ARM_NEON_SAVED_STATE64_COUNT ||
      regs->x[18] || regs->fp || regs->lr || regs->pc != (uintptr_t)th->continuation ||
      regs->cpsr != PSR64_USER64_DEFAULT || regs->reserved || regs->far || regs->esr ||
      th->machine.DebugData || t->task->task_debug)
    return KERN_NOT_SUPPORTED;
#if HAVE_MACHINE_THREAD_MATRIX_STATE
  if (th->machine.umatrix_hdr)
    return KERN_NOT_SUPPORTED;
#endif
  if (th->machine.cthread_self != tls)
    return KERN_NOT_SUPPORTED;
#ifdef KHI_SIMD
  if (neon_owner || !neon_matches(&state->ns.ns_64, t->resumes ? neon_id(t) : 0))
    return KERN_NOT_SUPPORTED;
#else
  if (state->ns.ns_64.fpcr != FPCR_DEFAULT || state->ns.ns_64.fpsr)
    return KERN_NOT_SUPPORTED;
  const unsigned char *v = (const unsigned char *)&state->ns.ns_64.v;
  for (unsigned i = 0; i < sizeof(state->ns.ns_64.v); ++i)
    if (v[i])
      return KERN_NOT_SUPPORTED;
#endif
  return KERN_SUCCESS;
}

static uintptr_t physical_sp(void) {
  uintptr_t value;
  __asm__ volatile("mov %0, sp" : "=r"(value));
  return value;
}

// Exercise the admission boundary on copies before either task is run.
// Never execute a foreign register write or install a test stack.
static bool check_rejections(struct carrier_task *t) {
  arm_context_t probe = t->context;
  uintptr_t sp = physical_sp();
  if (admit_state(t, &probe, tls_va, sp) ||
      admit_state(t, &probe, tls_va, stack_va) != KERN_INVALID_ADDRESS ||
      admit_state(t, &probe, tls_va, sp - 8) != KERN_INVALID_ADDRESS ||
      admit_state(t, &probe, stack_va, sp) != KERN_INVALID_ADDRESS)
    return false;
  probe.ss.ss_64.sp = stack_va - 16;
  if (admit_state(t, &probe, tls_va, sp) != KERN_INVALID_ADDRESS)
    return false;
  probe.ss.ss_64.sp = stack_top - 16;
  probe.ss.ss_64.x[18] = 1;
  if (admit_state(t, &probe, tls_va, sp) != KERN_NOT_SUPPORTED)
    return false;
  probe.ss.ss_64.x[18] = 0;
  probe.ss.ss_64.pc ^= 1ull << 56;
  if (admit_state(t, &probe, tls_va, sp) != KERN_NOT_SUPPORTED)
    return false;
  probe.ss.ss_64.pc ^= 1ull << 56;
  probe.ss.ss_64.cpsr |= PSR64_MODE_EL1;
  if (admit_state(t, &probe, tls_va, sp) != KERN_NOT_SUPPORTED)
    return false;
  probe.ss.ss_64.cpsr = PSR64_USER64_DEFAULT;
  uint64_t *fields[] = {&probe.ss.ss_64.fp, &probe.ss.ss_64.lr,
                        &probe.ss.ss_64.far, &probe.ss.ss_64.esr};
  for (unsigned i = 0; i < sizeof(fields) / sizeof(*fields); ++i) {
    *fields[i] = 1;
    if (admit_state(t, &probe, tls_va, sp) != KERN_NOT_SUPPORTED)
      return false;
    *fields[i] = 0;
  }
  probe.ns.ns_64.fpcr ^= 1u << 22;
  if (admit_state(t, &probe, tls_va, sp) != KERN_NOT_SUPPORTED)
    return false;
  probe.ns.ns_64.fpcr = FPCR_DEFAULT;
  ((unsigned char *)&probe.ns.ns_64.v)[511] = 1;
  if (admit_state(t, &probe, tls_va, sp) != KERN_NOT_SUPPORTED)
    return false;
  probe.ss.ss_64.x[16] = -90;
  return machine_trap(&probe.ss.ss_64) == KERN_NOT_SUPPORTED;
}
