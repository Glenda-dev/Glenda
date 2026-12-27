// All entries into this single CPU image are serialized. Bootstrap lock
// operations still check balanced acquisition. A contended lock on the only
// processor would deadlock, so detect it immediately instead of spinning.
static unsigned lock_depth;
static boolean_t virtual_irq;
boolean_t ml_set_interrupts_enabled(boolean_t enabled) {
  boolean_t previous = virtual_irq;
  virtual_irq = enabled;
  return previous;
}
static void acquire_local(void *lock) {
  if (!owned || __atomic_test_and_set((unsigned char *)lock, __ATOMIC_ACQUIRE))
    __builtin_trap();
  ++lock_depth;
}
static void release_local(void *lock) {
  if (!owned || !lock_depth ||
      !__atomic_load_n((unsigned char *)lock, __ATOMIC_RELAXED))
    __builtin_trap();
  --lock_depth;
  __atomic_clear((unsigned char *)lock, __ATOMIC_RELEASE);
}
void arm_usimple_lock_init(simple_lock_t lock, unsigned short type) {
  __builtin_memset(lock, 0, sizeof(*lock));
}
void lck_ticket_init(lck_ticket_t *lock, lck_grp_t *group) {
  __builtin_memset(lock, 0, sizeof(*lock));
}
void lck_spin_lock(lck_spin_t *lock) { acquire_local(lock); }
void lck_spin_unlock(lck_spin_t *lock) { release_local(lock); }
void lck_ticket_lock(lck_ticket_t *lock, lck_grp_t *group) {
  acquire_local(lock);
}
void lck_ticket_unlock(lck_ticket_t *lock) { release_local(lock); }
boolean_t lck_spin_try_lock(lck_spin_t *lock) {
  if (!owned || __atomic_test_and_set((unsigned char *)lock, __ATOMIC_ACQUIRE))
    return FALSE;
  ++lock_depth;
  return TRUE;
}
void lck_ticket_destroy(lck_ticket_t *lock, lck_grp_t *group) {
  if (__atomic_load_n((unsigned char *)lock, __ATOMIC_RELAXED))
    __builtin_trap();
  __builtin_memset(lock, 0, sizeof(*lock));
}
static unsigned char task_list_lock;
void carrier_tasks_lock(void) { acquire_local(&task_list_lock); }
void carrier_tasks_unlock(void) { release_local(&task_list_lock); }
static unsigned char ctid_lock;
void carrier_ctid_lock(void) { acquire_local(&ctid_lock); }
void carrier_ctid_unlock(void) { release_local(&ctid_lock); }

// IPC waitq port locks are acquired by waitq_init(SYNC_POLICY_INIT_LOCKED)
// and released by the kobject allocator before the port is published.
void hw_lck_ticket_init(hw_lck_ticket_t *lock, lck_grp_t *group) {
  __builtin_memset(lock, 0, sizeof(*lock));
}
void hw_lck_ticket_init_locked(hw_lck_ticket_t *lock, lck_grp_t *group) {
  hw_lck_ticket_init(lock, group);
  acquire_local(lock);
}
bool hw_lck_ticket_lock_try(hw_lck_ticket_t *lock, lck_grp_t *group) {
  if (!owned || __atomic_load_n((const unsigned char *)lock, __ATOMIC_ACQUIRE))
    return false;
  acquire_local(lock);
  return true;
}
void hw_lck_ticket_unlock(hw_lck_ticket_t *lock) { release_local(lock); }

static unsigned char control_locks[2];
static unsigned char *control_lock(thread_t th) {
  for (unsigned i = 0; i < 2; ++i)
    if (th == carrier_tasks[i].thread && task_list_lock)
      return &control_locks[i];
  __builtin_trap();
}
void carrier_control_lock(thread_t th) { acquire_local(control_lock(th)); }
void carrier_control_unlock(thread_t th) { release_local(control_lock(th)); }

#ifdef KHI_XNU_1_9
static unsigned char ledger_lock;
void carrier_ledger_lock(void) { acquire_local(&ledger_lock); }
void carrier_ledger_unlock(void) { release_local(&ledger_lock); }
#endif
