// The ARM64 PCB contains the single authoritative saved extension.
// Padding after FPCR does not enter the 520-byte transfer.
typedef arm_neon_saved_state64_t neon_bank;
_Static_assert(sizeof(((neon_bank *)0)->v) == 512 &&
               __builtin_offsetof(neon_bank, fpsr) == 512 &&
               __builtin_offsetof(neon_bank, fpcr) == 516, "ARM64 NEON layout");
extern void khi_neon_save(neon_bank *);
extern void khi_neon_load(const neon_bank *);
static struct carrier_task *neon_owner;

static bool neon_matches(const neon_bank *bank, unsigned id) {
  const unsigned char *v = (const unsigned char *)&bank->v;
  if (bank->fpsr != (id ? 1u << (id - 1) : 0) || bank->fpcr != id << 22)
    return false;
  for (unsigned i = 0; i < 512; ++i)
    if (v[i] != (id ? (unsigned char)(i ^ (id * 0x35)) : 0))
      return false;
  return true;
}

static void neon_seed(neon_bank *bank, unsigned id) {
  unsigned char *v = (unsigned char *)&bank->v;
  for (unsigned i = 0; i < 512; ++i)
    v[i] = (unsigned char)(i ^ (id * 0x35));
  bank->fpsr = 1u << (id - 1);
  bank->fpcr = id << 22;
}

static unsigned neon_id(struct carrier_task *t) {
  return t == &carrier_tasks[0] ? 1 : 2;
}

static void neon_clear(neon_bank *bank) {
  __builtin_memset(bank, 0, sizeof(*bank));
  // Keep the wipe even when this was the final use of a stack snapshot.
  __asm__ volatile("" : : "r"(bank) : "memory");
}

static bool neon_live(unsigned id) {
  neon_bank sample;
  khi_neon_save(&sample);
  bool ok = neon_matches(&sample, id);
  neon_clear(&sample);
  return ok;
}

// All port C is general-register-only. Check the normally clear control
// bank, then retain a distinct control value across the actual switch.
static bool neon_enter(struct carrier_task *t, neon_bank *control) {
  if (neon_owner || current_thread() != &t->thread || !neon_live(0))
    return false;
  neon_bank *bank = &t->context.ns.ns_64;
  neon_seed(control, 3);
  khi_neon_load(control);
  khi_neon_save(control);
  if (!neon_matches(control, 3))
    goto rejected;
  neon_owner = t;
  khi_neon_load(bank);
  if (!t->resumes) {
    if (!neon_live(0))
      goto rejected;
    neon_seed(bank, neon_id(t));
    khi_neon_load(bank);
  }
  neon_clear(bank);
  if (neon_live(neon_id(t)))
    return true;
rejected:
  neon_clear(bank);
  neon_clear(control);
  khi_neon_load(control);
  neon_owner = NULL;
  return false;
}

static bool neon_leave(struct carrier_task *t, neon_bank *control) {
  neon_bank *bank = &t->context.ns.ns_64;
  bool ok = neon_owner == t && current_thread() == &t->thread &&
            neon_matches(bank, 0);
  khi_neon_save(bank);
  ok = ok && neon_matches(bank, neon_id(t));
  neon_owner = NULL;
  khi_neon_load(control);
  ok = ok && neon_live(3);
  neon_clear(control);
  khi_neon_load(control);
  if (!ok || !t->thread.continuation)
    neon_clear(bank);
  return ok && neon_live(0);
}
