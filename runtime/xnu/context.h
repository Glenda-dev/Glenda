#include <khi_cpsr.inc>

// Internal Mach state only. The physical carrier keeps its own SP, TLS,
// interrupt state and callee-saved registers throughout these operations.
// x19..x21 carry the iteration, thread ID and logical TLS. Fill the
// remaining preserved registers with a distinct pattern for each owner.
static uint64_t preserved_word(struct carrier_task *t, unsigned reg) {
  if (!t->resumes)
    return 0;
  return ((uint64_t)reg << 56) ^ (thread_tid(t->thread) << 24) ^
         (t->saved_tls << 8) ^ t->resumes;
}

static bool preserved_words(struct carrier_task *t, const uint64_t *bank) {
  for (unsigned i = 22; i <= 28; ++i)
    if (bank[i] != preserved_word(t, i))
      return false;
  return true;
}

static bool save_context(struct carrier_task *t) {
  thread_t th = t->thread;
  if (t->stored || !th->continuation || th->parameter != t ||
      t->context.ss.ss_64.pc != (uintptr_t)th->continuation)
    return false;
  saved_state_to_thread_state64(&t->context.ss, &t->suspended);
  if (!preserved_words(t, t->suspended.x) ||
      t->suspended.x[19] != t->resumes || t->suspended.x[20] != thread_tid(th) ||
      t->suspended.x[21] != t->saved_tls || t->suspended.sp != stack_top - 16 ||
      t->suspended.pc != (uintptr_t)th->continuation)
    return false;
  // A suspended task cannot depend on a second live register bank.
  __builtin_memset(t->context.ss.ss_64.x, 0, sizeof(t->context.ss.ss_64.x));
  t->stored = true;
  return true;
}

static bool context_matches(struct carrier_task *t, const arm_thread_state64_t *s) {
  const arm_saved_state64_t *r = &t->context.ss.ss_64;
  return s->pc == (uintptr_t)t->thread->continuation && s->sp == r->sp &&
         s->pc == r->pc && !s->lr && !s->fp && !s->x[18] &&
         preserved_words(t, s->x) && s->x[19] == t->resumes &&
         s->x[20] == thread_tid(t->thread) &&
         s->x[21] == t->saved_tls && s->cpsr == r->cpsr;
}

static bool load_context(struct carrier_task *t) {
  if (!t->stored)
    return !t->resumes;
  arm_thread_state64_t *s = &t->suspended;
  arm_saved_state64_t *r = &t->context.ss.ss_64;
  if (!context_matches(t, s))
    return false;
  // At B's quantum expiry both continuations have the same logical PC
  // and SP. Reject swapping the images before consuming either image.
  if (t == &carrier_tasks[1] && !t->restores) {
    arm_thread_state64_t invalid = *s;
    invalid.x[28] ^= 1;
    if (context_matches(t, &invalid))
      return false;
    struct carrier_task *a = &carrier_tasks[0];
    if (!a->stored || s->pc != a->suspended.pc || s->sp != a->suspended.sp ||
        context_matches(a, s) || context_matches(t, &a->suspended))
      return false;
  }
  for (unsigned i = 0; i < 29; ++i)
    if (r->x[i])
      return false;
  thread_state64_to_saved_state(s, &t->context.ss);
  for (unsigned i = 0; i < 29; ++i)
    if (r->x[i] != s->x[i])
      return false;
  if (r->cpsr != s->cpsr || r->fp != s->fp || r->lr != s->lr ||
      r->sp != s->sp || r->pc != s->pc)
    return false;
  __builtin_memset(s, 0, sizeof(*s));
  t->stored = false;
  ++t->restores;
  return true;
}
