// Compile with the actual XNU translation unit to use its private bootstrap
// template. No shadow thread structures or scheduler harness are involved.
#ifdef KHI_BOOTSTRAP_INVENTORY
#include <kern/thread.c>
#else
#include <khi_thread.inc>
#endif
#include <arm/cpu_data_internal.h>

#include "pmap.h"

#ifdef KHI_XNU_1_9
typedef int ledger_entry_id_t;
#define sched_boot_pset (&pset0)
#endif

struct carrier_task {
  task_t task;
  thread_t thread;
  struct thread_ro ro;
  arm_context_t context;
  uint64_t saved_tls;
  unsigned resumes, restores;
  arm_thread_state64_t suspended;
#ifdef KHI_SIMD
  unsigned char suspended_neon[520];
#endif
  bool stored;
};

static struct carrier_task carrier_tasks[2];
extern bool carrier_ledger_live(ledger_t, ledger_entry_id_t);
extern bool carrier_ledger_drop(thread_t, ledger_entry_id_t);
vm_map_t carrier_task_map(task_t task) {
  if (task == kernel_task)
    return kernel_map;
  for (unsigned i = 0; i < 2; ++i)
    if (task == carrier_tasks[i].task)
      return carrier_vm_map(&spaces[i], tls_va, stack_va);
  __builtin_trap();
}
arm_context_t *carrier_state(thread_t th) {
  for (unsigned i = 0; i < 2; i++)
    if (th && carrier_tasks[i].thread == th)
      return &carrier_tasks[i].context;
  __builtin_trap();
}
#define cpu (*master_processor)
static thread_t boot_thread, kernel_worker, quantum_owner;
static struct thread_ro worker_ro;
static uint64_t ticks;
static unsigned failure;
static uintptr_t carrier_top;

static bool on_carrier_stack(void) {
  uintptr_t sp;
  __asm__ volatile("mov %0, sp" : "=r"(sp));
  return !(sp & 15) && sp >= carrier_top - 65536 && sp <= carrier_top;
}

thread_t current_thread(void) { return cpu.active_thread; }
uint64_t ml_get_timebase(void) { return ticks; }
void ml_set_decrementer(uint32_t value) { BootCpuData.cpu_decrementer = value; }
uint64_t mach_absolute_time(void) { return ticks; }
uint64_t mach_approximate_time(void) { return ticks; }
void ml_get_power_state(boolean_t *interrupt, boolean_t *idle) {
  *interrupt = FALSE;
  *idle = FALSE;
}

void zone_require_ro(zone_id_t zone, vm_size_t size, void *ptr) {
  if (zone != ZONE_ID_THREAD_RO || size != sizeof(struct thread_ro) ||
      (ptr != &worker_ro && ptr != &carrier_tasks[0].ro && ptr != &carrier_tasks[1].ro))
    __builtin_trap();
}

#include "trap.h"
#ifdef KHI_SIMD
#include "simd.h"
#endif
#include "admission.h"
#include "context.h"

static void resume_task(void *parameter, wait_result_t result) {
  struct carrier_task *t = parameter;
  thread_t th = current_thread();
  volatile uint64_t *tls = resolve(th, th->machine.cthread_self);
  volatile uint64_t *frame = resolve(th, t->context.ss.ss_64.sp);
  if (!on_carrier_stack() || !tls || !frame || *frame != thread_tid(th) ||
      th != t->thread || get_threadtask(th) != t->task ||
      !task_is_active(t->task) || !thread_is_active(th) ||
      result != THREAD_AWAKENED || t->saved_tls != *tls ||
      th->kernel_stack != 0 || t->context.ss.ss_64.sp != stack_top - 16) {
    failure = 1;
    return;
  }
#ifdef KHI_PRODUCERS
  extern int khi_producer(unsigned, unsigned);
  if (khi_producer(t == &carrier_tasks[1], t->resumes)) {
    failure = 0x52;
    return;
  }
#endif
#ifdef KHI_PREEMPT
  if (t == &carrier_tasks[1] && !t->resumes) {
    extern uint64_t khi_busy(uint64_t cookie);
    uint64_t tid = thread_tid(th), saved = *tls;
    if (khi_busy(tid) != 0xc03141 || !on_carrier_stack() ||
        current_thread() != th || thread_tid(th) != tid || *frame != tid ||
        get_threadtask(th) != t->task || *tls != saved ||
        resolve(th, th->machine.cthread_self) != tls ||
        resolve(th, t->context.ss.ss_64.sp) != frame) {
      failure = 0x53;
      return;
    }
  }
#endif
#ifdef KHI_CHANNELS
  // Only the selected, live private B thread may enter the approved
  // built-in image. It cannot run under the boot thread or task A.
  if (t == &carrier_tasks[1] && !t->resumes) {
    extern int khi_program_main(void);
    if (get_threadtask(th) == kernel_task || khi_program_main()) {
      failure = 0x51;
      return;
    }
  }
#endif
  extern bool carrier_private_right(task_t, unsigned, unsigned);
  if (!carrier_private_right(t->task, t == &carrier_tasks[1], t->resumes)) {
    failure = 0x55;
    return;
  }
  if (t->context.ss.ss_64.x[19] != t->resumes ||
      !preserved_words(t, t->context.ss.ss_64.x)) {
    failure = 2;
    return;
  }
  if (!activity_probe(&t->context.ss.ss_64, &frame[1])) {
    failure = 0x56;
    return;
  }
  t->context.ss.ss_64.x[16] = (uint64_t)-89;
  t->context.ss.ss_64.x[0] = t->context.ss.ss_64.sp + 8;
  if (machine_trap(&t->context.ss.ss_64) != KERN_SUCCESS || !frame[1] ||
      (uint64_t)(uint32_t)frame[1] * frequency !=
          (frame[1] >> 32) * 1000000000) {
    failure = 3;
    return;
  }
  t->context.ss.ss_64.x[19] = ++t->resumes;
  *tls += thread_tid(th);
  t->saved_tls = *tls;
  t->context.ss.ss_64.x[20] = thread_tid(th);
  t->context.ss.ss_64.x[21] = t->saved_tls;
  for (unsigned i = 22; i <= 28; ++i)
    t->context.ss.ss_64.x[i] = preserved_word(t, i);
}

extern int carrier_wait(thread_t, event64_t);
extern void carrier_tasks_lock(void);
extern void carrier_tasks_unlock(void);
extern bool carrier_task_hold(task_t);
extern void carrier_task_release(task_t);
void carrier_control_lock(thread_t);
void carrier_control_unlock(thread_t);

// Keep a task hold nested with an independent thread stop across the KHI
// return. A task release must never consume the thread's own stop.
static bool hold_blocked(struct carrier_task *t) {
  task_t task = t->task;
  thread_t th = t->thread;
  carrier_tasks_lock();
  bool ok = task->active && th->active && task->thread_count == 1 &&
            carrier_task_hold(task) && !carrier_task_hold(task);
  carrier_control_lock(th);
#ifdef KHI_XNU_1_9
  ok = ok && thread_suspend(th) == KERN_SUCCESS &&
#else
  ok = ok && thread_suspend_internal(th, THREAD_SUSPEND_NORMAL) == KERN_SUCCESS &&
#endif
       task->suspend_count == 2 && th->suspend_count == 2 &&
       th->user_stop_count == 1 && (th->ast & AST_APC);
  carrier_control_unlock(th);
  carrier_tasks_unlock();
  return ok;
}

static bool release_blocked(struct carrier_task *t) {
  task_t task = t->task;
  thread_t th = t->thread;
  if (!(th->state & TH_WAIT) || th->state & TH_RUN ||
      task->suspend_count != 2 || th->suspend_count != 2)
    return false;
  carrier_tasks_lock();
  carrier_task_release(task);
  bool ok = task->suspend_count == 1 && th->suspend_count == 2;
  carrier_task_release(task);
  carrier_control_lock(th);
  ok = ok && !task->suspend_count && th->suspend_count == 1 &&
#ifdef KHI_XNU_1_9
       thread_resume(kernel_worker) == KERN_INVALID_ARGUMENT &&
       thread_resume(th) == KERN_SUCCESS && thread_resume(th) == KERN_FAILURE &&
#else
       thread_resume_internal(th, THREAD_SUSPEND_LEGACY) == KERN_FAILURE &&
       thread_resume_internal(th, THREAD_SUSPEND_NORMAL) == KERN_SUCCESS &&
       thread_resume_internal(th, THREAD_SUSPEND_NORMAL) == KERN_FAILURE &&
#endif
       !th->suspend_count && !th->user_stop_count && (th->ast & AST_APC);
  // The only APC source in this profile is the just-released hold. The
  // continuation has never returned to execution while it was pending.
  if (ok)
    thread_ast_clear(th, AST_APC);
  carrier_control_unlock(th);
  carrier_tasks_unlock();
  return ok;
}

extern thread_t carrier_wake(event64_t);
enum { disk_completion = 1 };

static void run(void *parameter, wait_result_t result) {
  struct carrier_task *t = parameter;
  resume_task(t, result);
  if (failure)
    return;
  thread_t th = current_thread();
  th->continuation = resume_task;
  t->context.ss.ss_64.pc = (uintptr_t)resume_task;
  if (t == &carrier_tasks[0]) {
    if (carrier_wait(th, disk_completion))
      failure = 4;
  } else {
#ifdef KHI_REMAP
    if (!reattach_stack(carrier_tasks[0].thread, th)) {
      failure = 0x54;
      return;
    }
#endif
    if (!release_blocked(&carrier_tasks[0])) {
      failure = 25;
      return;
    }
    thread_t waiting = carrier_tasks[0].thread;
    if (carrier_wake(disk_completion + 1) || !waiting ||
        !(waiting->state & TH_WAIT) ||
        carrier_wake(disk_completion) != waiting || carrier_wake(disk_completion)) {
      failure = 5;
      return;
    }
    spl_t level = splsched();
    thread_lock(waiting);
    if (waiting->state != TH_RUN || waiting->chosen_processor != &cpu ||
        thread_get_runq(waiting) != &cpu)
      failure = 5;
    thread_unlock(waiting);
    splx(level);
  }
}

extern thread_t carrier_thread_alloc(zone_t, unsigned);
extern void carrier_thread_drop(thread_t, unsigned);
thread_t carrier_thread_storage(task_t task) {
  if (task && task == kernel_task && !kernel_worker) {
    kernel_worker = carrier_thread_alloc(thread_zone, 0);
    return kernel_worker;
  }
  for (unsigned i = 0; i < 2; ++i)
    if (task && task == carrier_tasks[i].task && !carrier_tasks[i].thread) {
      carrier_tasks[i].thread = carrier_thread_alloc(thread_zone, i + 1);
      return carrier_tasks[i].thread;
    }
  __builtin_trap();
}

void carrier_thread_ro_init(task_t task, thread_t th) {
  if (task == kernel_task && th == kernel_worker && !th->t_tro) {
    worker_ro.tro_owner = th;
    worker_ro.tro_task = task;
    th->t_tro = &worker_ro;
    return;
  }
  for (unsigned i = 0; i < 2; ++i) {
    struct carrier_task *t = &carrier_tasks[i];
    if (task == t->task && th == t->thread && !th->t_tro) {
      t->ro.tro_owner = th;
      t->ro.tro_task = task;
      th->t_tro = &t->ro;
      return;
    }
  }
  __builtin_trap();
}

extern task_t carrier_task_alloc(unsigned);
extern void carrier_task_drop(task_t, unsigned);
void carrier_task_free(task_t task) {
  for (unsigned i = 0; i < 2; ++i) {
    struct carrier_task *t = &carrier_tasks[i];
    if (t->task == task && !t->thread) {
      t->task = NULL;
      carrier_task_drop(task, 2 - i);
      return;
    }
  }
  __builtin_trap();
}

static int start_task(unsigned i) {
  struct carrier_task *t = &carrier_tasks[i];
  task_t task = t->task = carrier_task_alloc(i + 1);
  if (task_create_internal(TASK_NULL, NULL, NULL, FALSE, TRUE, TRUE, 0, 0, 0, 0,
                           task) != KERN_SUCCESS)
    return -1;
  thread_t created = NULL;
  if (thread_create_internal(task, BASEPRI_DEFAULT, run, t, 0, &created) !=
      KERN_SUCCESS)
    return -1;
  carrier_tasks_unlock();
  thread_t th = t->thread;
  if (!th || created != th || !th->ctid || ctid_get_thread_unsafe(th->ctid) != th)
    return -1;
  if (th->req_base_pri != BASEPRI_DEFAULT || th->base_pri != BASEPRI_DEFAULT ||
      th->sched_pri != BASEPRI_DEFAULT || th->sched_mode != TH_MODE_TIMESHARE)
    return -1;
  if (!carrier_ledger_live(th->t_threadledger, thread_ledgers.cpu_time) ||
      (i && carrier_tasks[0].thread->t_threadledger == th->t_threadledger))
    return -1;
  if (th->machine.upcb != &t->context.ss ||
      th->machine.uNeon != &t->context.ns ||
      th->machine.upcb->ash.flavor != ARM_SAVED_STATE64 ||
      th->machine.uNeon->nsh.flavor != ARM_NEON_SAVED_STATE64 ||
      map_task(i, th))
    return -1;
  t->context.ss.ss_64.sp = stack_top - 16;
  t->context.ss.ss_64.pc = (uintptr_t)run;
  t->saved_tls = task->task_uniqueid;
  carrier_tasks_lock();
  carrier_control_lock(th);
  thread_start(th);
  bool started = clear_wait(th, THREAD_AWAKENED) == KERN_NOT_WAITING;
  spl_t level = splsched();
  thread_lock(th);
  started = started && th->started && th->state == TH_RUN &&
            th->chosen_processor == &cpu && thread_get_runq(th) == &cpu;
  thread_unlock(th);
  splx(level);
  carrier_control_unlock(th);
  carrier_tasks_unlock();
  if (!started)
    return -1;
  return 0;
}

// The ARM64 assembly Switch_context/Call_continuation contract is split
// into bounded activations. No caller frame survives a suspension. The
// only live machine values crossing a boundary are in the task record.
static __attribute__((noinline)) int carrier_switch_context(thread_t old,
                                                            thread_t next) {
  if (current_thread() != old || !next || !thread_is_active(next) ||
      next->suspend_count || get_threadtask(next)->suspend_count ||
      next->kernel_stack || next->state != TH_RUN || !next->continuation ||
      !next->parameter)
    return -4;
  struct carrier_task *t =
      next == carrier_tasks[0].thread ? &carrier_tasks[0] : &carrier_tasks[1];
  if (next != t->thread || next->parameter != t || !load_context(t) ||
      admit_state(t, &t->context, next->machine.cthread_self, physical_sp()))
    return -21;
#ifdef KHI_XNU_1_9
  processor_state_update_from_thread(&cpu, next, false);
#else
  processor_state_update_from_new_thread(&cpu, next, false);
#endif
  cpu.first_timeslice = true;
  next->machine.CpuDatap = &BootCpuData;
  next->machine.pcpu_data_base_and_cpu_number =
      ml_make_pcpu_base_and_cpu_number(0, 0);
  BootCpuData.cpu_active_thread = next;
  cpu.active_thread = next;
  return 0;
}

static __attribute__((noinline)) int
carrier_call_continuation(struct carrier_task *task) {
  thread_t th = current_thread();
  thread_continue_t continuation = th->continuation;
  if (th != task->thread || th->parameter != task ||
      task->context.ss.ss_64.pc != (uintptr_t)continuation)
    return -5;
  uintptr_t before, after;
  __asm__ volatile("mov %0, sp" : "=r"(before));
#ifdef KHI_SIMD
  neon_bank control;
  if (!neon_enter(task, &control))
    return -28;
#endif
  th->continuation = NULL;
  continuation(task, th->wait_result);
#ifdef KHI_SIMD
  if (!neon_leave(task, &control))
    return -29;
#endif
  __asm__ volatile("mov %0, sp" : "=r"(after));
  if (current_processor() != &cpu || before != after || !on_carrier_stack() ||
      current_thread() != th || failure)
    return -5;
  return 0;
}

extern bool carrier_ipc_drained(void);
static int finish_task(struct carrier_task *t) {
  thread_t th = t->thread;
  task_t task = get_threadtask(th);
#ifdef KHI_SIMD
  if (neon_owner || !neon_matches(t->suspended_neon, 0) ||
      !neon_matches(&t->context.ns.ns_64, 0) || !neon_live(0))
    return -30;
#endif
  if (t->resumes != 2 || th->continuation || t->stored ||
      t->restores != (t == &carrier_tasks[0] ? 1 : 2))
    return -8;
  carrier_tasks_lock();
  if (task_terminate_internal(task) != KERN_SUCCESS || task->active ||
      th->active || !(th->sched_flags & TH_SFLAG_ABORT) ||
      !(th->ast & AST_APC) || task->suspend_count != 1 ||
      th->suspend_count != 1 || task_terminate_internal(task) != KERN_FAILURE ||
      thread_terminate_internal(th) != KERN_TERMINATED) {
    carrier_tasks_unlock();
    return -26;
  }
  thread_ast_clear(th, AST_APC);
  th->state = TH_TERMINATE;
  SCHED(run_count_decr)(th);
  th->parameter = NULL;
  BootCpuData.cpu_active_thread = cpu.active_thread = boot_thread;
  if (os_atomic_dec(&task->active_thread_count, relaxed) != 0)
    __builtin_trap();
  thread_terminate_queue_invoke(&th->mpsc_links, &thread_terminate_queue);
  if (task->thread_count || terminated_tasks_count != 1 ||
      terminated_threads_count != 1 ||
      queue_first(&terminated_tasks) != (queue_entry_t)task ||
      queue_first(&terminated_threads) != (queue_entry_t)th)
    __builtin_trap();
  queue_remove(&terminated_threads, th, thread_t, threads);
  --terminated_threads_count;
  carrier_tasks_unlock();
  extern void carrier_thread_ipc_drop(thread_t);
  carrier_thread_ipc_drop(th);
  if (!queue_empty(&task->threads) || task_is_active(task) ||
      thread_is_active(th))
    return -9;
  if (!retire_pages(th))
    return -16;
  if (resolve(th, tls_va) || resolve(th, t->context.ss.ss_64.sp))
    return -16;
  ctid_t old_id = th->ctid;
  ctid_table_remove(th);
  task_deallocate_grp(task, TASK_GRP_INTERNAL);
  if (ctid_get_thread_unsafe(old_id) || os_ref_get_count(&task->ref_count) != 2)
    return -20;
  if (!carrier_ledger_drop(th, thread_ledgers.cpu_time))
    return -31;
  machine_thread_destroy(th);
  if (thread_ref_release(th) || !thread_ref_release(th))
    return -17;
  task_deallocate(task);
  if (os_ref_get_count(&task->ref_count) != 1 || task->map != th->map ||
      !task->itk_space || terminated_tasks_count != 1)
    return -17;
  th->machine.CpuDatap = NULL;
  th->machine.cthread_self = 0;
  th->map = NULL;
  th->t_tro = NULL;
  t->ro.tro_task = NULL;
  t->ro.tro_owner = NULL;
  t->thread = NULL;
  carrier_thread_drop(th, t == &carrier_tasks[0] ? 2 : 1);
  task_deallocate(task);
  if (t->task || terminated_tasks_count)
    return -17;
  t->context.ss.ss_64.pc = t->context.ss.ss_64.sp = t->saved_tls = 0;
  return 0;
}

#include "start.h"

// Return to the stable carrier before invoking the next continuation.
// A positive value identifies the event observed by the KHI console.
void carrier_quantum_expire(timer_call_param_t owner,
                            timer_call_param_t reserved) {
  if (owner != &cpu || reserved || !quantum_owner ||
      current_thread() != quantum_owner)
    __builtin_trap();
  cpu.first_timeslice = false;
}

static int dispatch(uint64_t now, uint64_t expiry) {
  if (now < ticks)
    return -1;
  ticks = now;
  if (!carrier_clock_service(ticks, frequency))
    return -57;
  if (quantum_owner) {
    if (!expiry || expiry > now ||
        carrier_switch_context(boot_thread, quantum_owner))
      return -18;
    struct timer_call *timer = &cpu.running_timers[RUNNING_TIMER_QUANTUM];
    timer->tc_func(timer->tc_param0, NULL);
    if (!(SCHED(processor_csw_check)(&cpu) & AST_PREEMPT))
      return -14;
    if (quantum_owner != carrier_tasks[1].thread || !save_context(&carrier_tasks[1]))
      return -28;
    SCHED(processor_enqueue)(&cpu, quantum_owner, SCHED_TAILQ);
    quantum_owner = NULL;
    BootCpuData.cpu_active_thread = cpu.active_thread = boot_thread;
    return 5;
  }
  if (expiry)
    return -19;
  thread_t th = SCHED(choose_thread)(&cpu, MINPRI, NULL, AST_NONE);
  if (!th)
    return -3;
  unsigned id = th == carrier_tasks[0].thread ? 0 : 1;
  struct carrier_task *t = &carrier_tasks[id];
  int status = carrier_switch_context(boot_thread, th);
  if (status)
    return status;
  status = carrier_call_continuation(t);
  if (status)
    return status;
  if (th->continuation && !save_context(t))
    return -27;
  if (!th->continuation) {
    status = finish_task(t);
    if (status)
      return status;
    if (SCHED(processor_queue_empty)(&cpu) &&
        (!carrier_vm_drained() || !carrier_ipc_drained() ||
         ctid_table.cidt_count != 2 || tasks_count != 1 || threads_count != 1 ||
         queue_first(&tasks) != (queue_entry_t)kernel_task ||
         !queue_empty(&terminated_tasks) || !queue_empty(&terminated_threads) ||
         queue_first(&threads) != (queue_entry_t)kernel_worker ||
         !carrier_worker_live() || sched_run_buckets[TH_BUCKET_RUN] ||
         carrier_tasks[0].thread || carrier_tasks[1].thread ||
         carrier_tasks[0].task || carrier_tasks[1].task))
      return -11;
    status = 3 + id;
  } else if (th->state & TH_WAIT) {
    th->state &= ~TH_RUN;
    SCHED(run_count_decr)(th);
    BootCpuData.cpu_active_thread = cpu.active_thread = boot_thread;
    if (id || !hold_blocked(t))
      return -24;
#ifdef KHI_REMAP
    if (!detach_stack(th))
      return -54;
#endif
    status = 1;
  } else {
    // Keep the current selection until KHI reports the quantum expiry.
    if (SCHED(processor_csw_check)(&cpu) & AST_PREEMPT)
      return -13;
    quantum_owner = th;
    status = 2;
  }
  BootCpuData.cpu_active_thread = cpu.active_thread = boot_thread;
  return status;
}

// Only one CPU is admitted to this image, and no other carrier may enter
// the image until this activation returns. The release exits the critical
// section before a KHI yield.
static unsigned char owned;
#include "locks.h"
void lck_spin_assert(const lck_spin_t *lock, unsigned type) {
  // thread_setrun requires the available-cores lock to be free.
  if (owned && type == LCK_ASSERT_NOTOWNED && lock == &sched_available_cores_lock &&
      !__atomic_load_n((const unsigned char *)lock, __ATOMIC_ACQUIRE))
    return;
  if (!owned || type != LCK_ASSERT_OWNED ||
      (lock != &sched_available_cores_lock &&
       (!kernel_worker || lock != &kernel_worker->sched_lock) &&
       (!carrier_tasks[0].thread || lock != &carrier_tasks[0].thread->sched_lock) &&
       (!carrier_tasks[1].thread || lock != &carrier_tasks[1].thread->sched_lock)))
    __builtin_trap();
}
void lck_ticket_assert_owned(const lck_ticket_t *lock) {
  if (!owned || lock != &sched_boot_pset->sched_lock)
    __builtin_trap();
}
uint32_t glenda_xnu_boot(uint64_t now, uint64_t hz, uintptr_t top) {
  if (__atomic_test_and_set(&owned, __ATOMIC_ACQUIRE))
    return 0;
  uint32_t quantum = 0;
  if (hz >= 1000000 && hz <= UINT32_MAX && !frequency && top >= 65536 &&
      !(top & 4095)) {
    frequency = hz;
    carrier_top = top;
    ticks = now;
    if (on_carrier_stack()) {
      carrier_arm_init();
      if (initialized == 3 && tasks_count == 3 && threads_count == 3 && carrier_worker_live() &&
          startup_phase == STARTUP_SUB_MACH_IPC && log_records)
        quantum = std_quantum;
    }
  }
  if (lock_depth)
    __builtin_trap();
  __atomic_clear(&owned, __ATOMIC_RELEASE);
  return quantum;
}

int glenda_xnu_step(uint64_t now, uint64_t expiry) {
  if (__atomic_test_and_set(&owned, __ATOMIC_ACQUIRE))
    return -12;
  int result = -15;
  if (initialized == 3 && on_carrier_stack() && carrier_worker_live())
    result = dispatch(now, expiry);
  if (lock_depth)
    __builtin_trap();
  __atomic_clear(&owned, __ATOMIC_RELEASE);
  return result;
}

// Unsupported branches never report success. This profile has no armed
// wait timers, interrupt-context ledger charges or kdebug consumers.
unsigned int kdebug_enable;
boolean_t timer_call_cancel(timer_call_t call) { __builtin_trap(); }
void ledger_credit_sched(thread_t thread, ledger_t ledger,
                         ledger_entry_id_t entry, ledger_amount_t amount) {
  __builtin_trap();
}
#include "svc.h"
