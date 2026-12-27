// VMAPPLE has no platform boot arguments, device-tree overrides or debug
// sink in this profile. Count startup log records for the local observer.
static unsigned phase_events;
static unsigned initialized;
static unsigned exception_option_reads;

void kernel_debug_string_early(const char *message) {
  if (message && message[0])
    ++phase_events;
}

boolean_t PE_parse_boot_argn(const char *name, void *value, int capacity) {
  if (name && value && capacity == sizeof(int) &&
      !__builtin_strcmp(name, "-panic_on_exception_triage"))
    ++exception_option_reads;
  return FALSE;
}

boolean_t PE_get_default(const char *property, void *value, unsigned size) {
  return FALSE;
}

extern void carrier_clock_start(uint32_t hz);
uint32_t expecting_ipi_wfe_timeout_usec = 60;
uint64_t expecting_ipi_wfe_timeout_mt;

boolean_t PE_parse_boot_arg_str(const char *name, char *dst, int size) {
  return FALSE;
}

// Record selected diagnostics until the KHI console can be used again.
static volatile unsigned log_records;
void kprintf(const char *fmt, ...) {
  if (fmt && *fmt)
    ++log_records;
}
int printf(const char *fmt, ...) {
  if (fmt && *fmt)
    ++log_records;
  return 0;
}

// Follow the single-CPU ARM early startup sequence. KHI preinstalls
// the memory map, CPU identity and stack, with no raw vector write path.
#ifdef KHI_XNU_1_9
#if __AMP__
#error KHI does not implement asymmetric processor accounting
#endif
// The upstream non-AMP recount_processor_init has no state to seed.
void recount_processor_init(processor_t processor) {
  if (processor != &cpu)
    __builtin_trap();
}
const char version[] = "XNU 12377.1.9 KHI ARM64";
const int version_major = 12377, version_minor = 1;
#else
const char version[] = "XNU 12377.121.6 KHI ARM64";
// Source release coordinates, not a Darwin userland version.
const int version_major = 12377, version_minor = 121;
#endif
machine_info_data_t machine_info;
static void carrier_arm_init(void) {
  volatile struct compact_id_table *table = &ctid_table;
  table->cidt_array[0] = ctid_table_array0;
  table->cidt_bitmap[0] = ctid_table_bits0;
  bitmap_full(ctid_table_bits0, COMPACT_ID_COUNT_BASE);
  bitmap_clear(ctid_table_bits0, 0);
  table->cidt_first_free = 1;
  table->cidt_count = 1;
  BootCpuData.cpu_number = 0;
  CpuDataEntries[0].cpu_data_vaddr = &BootCpuData;
  boot_thread = thread_bootstrap();
  boot_thread->machine.CpuDatap = &BootCpuData;
  boot_thread->machine.pcpu_data_base_and_cpu_number =
      ml_make_pcpu_base_and_cpu_number(0, 0);
  BootCpuData.cpu_active_thread = boot_thread;
  cpu.active_thread = boot_thread;
  boot_thread->machine.preemption_count = 0;
  carrier_clock_start(frequency);
  kernel_debug_string_early("kernel_startup_bootstrap");
  kernel_startup_bootstrap();
  timer_call_init();
  processor_bootstrap();
  if (processor_array[0] != &cpu || cpu.processor_set != sched_boot_pset)
    __builtin_trap();
  cpu.active_thread = boot_thread;
  kernel_startup_initialize_upto(STARTUP_SUB_KPRINTF);
  kernel_bootstrap();
}

#ifdef KHI_XNU_1_9
// sched_init() directly initializes the boot processor on this release.
void carrier_time_init(void) {
  initialized = 1;
#else
static void carrier_cpu_init(void) {
  SCHED(processor_init)(&cpu);
  initialized = 1;
}
STARTUP(PERCPU, STARTUP_RANK_FIRST, carrier_cpu_init);

static void carrier_time_init(void) {
#endif
  if (initialized != 1 || !boot_thread)
    return;
  clock_timebase_init();
  if (!std_quantum)
    return;
  initialized = 2;
}
#ifndef KHI_XNU_1_9
STARTUP(SCHED, STARTUP_RANK_SECOND, carrier_time_init);
#endif

extern void carrier_ipc_check(task_t a, task_t b);
extern bool carrier_restartable_ready(void);
extern uint64_t host_statistics_time_window;
extern bool panic_on_exception_triage;
// The supervisor already supplied this sole kernel stack. Attaching it
// records its ownership; the carrier never loads SP from guest memory.
void carrier_bind_stack(thread_t thread) {
  if (!on_carrier_stack() || thread != kernel_worker || thread->kernel_stack ||
      get_threadtask(thread) != kernel_task || current_thread() != &init_thread)
    __builtin_trap();
  thread->kernel_stack = carrier_top - 65536;
}

static bool carrier_worker_live(void) {
  thread_t th = kernel_worker;
  return th && th == boot_thread && current_thread() == th &&
         BootCpuData.cpu_active_thread == th && current_processor() == &cpu &&
         get_threadtask(th) == kernel_task && kernel_task->thread_count == 1 &&
         kernel_task->active_thread_count == 1 && th->active && th->started &&
         th->state == TH_RUN && th->map == kernel_map && !th->continuation &&
         th->kernel_stack == carrier_top - 65536 &&
         th->reserved_stack == th->kernel_stack && th->ctid &&
         ctid_get_thread_unsafe(th->ctid) == th && th->ipc_active &&
         !th->machine.upcb && !th->machine.uNeon && !th->machine.cthread_self &&
         th->sched_mode == TH_MODE_FIXED && th->sched_pri == MAXPRI_KERNEL &&
         carrier_ledger_live(th->t_threadledger, thread_ledgers.cpu_time);
}

extern void carrier_bootstrap_services(void);
extern bool carrier_clock_service(uint64_t, uint32_t);
void carrier_kernel_continue(void *parameter, wait_result_t result) {
  if (parameter || result != THREAD_AWAKENED || !carrier_worker_live() ||
      !on_carrier_stack() || threads_count != 1 || tasks_count != 1)
    __builtin_trap();
  carrier_bootstrap_services();
  if (!carrier_clock_service(ticks, frequency))
    __builtin_trap();
  if (!carrier_restartable_ready() || !frequency ||
      host_statistics_time_window != frequency || exception_option_reads != 1 ||
      panic_on_exception_triage)
    __builtin_trap();
  if (initialized == 2 && phase_events && !start_task(0) && !start_task(1)) {
    carrier_ipc_check(carrier_tasks[0].task, carrier_tasks[1].task);
    if (check_rejections(&carrier_tasks[0]) &&
        check_rejections(&carrier_tasks[1]))
      initialized = 3;
  }
}

// Translate load_context into a one-shot continuation handoff on the
// current approved stack. The temporary init_thread is never scheduled.
void carrier_load_context(thread_t thread) {
  if (initialized != 2 || !on_carrier_stack() || thread != kernel_worker ||
      boot_thread != &init_thread || current_thread() != boot_thread ||
      thread->machine.CpuDatap != &BootCpuData || thread->state != TH_RUN ||
      thread->continuation != carrier_kernel_continue || thread->parameter ||
      thread->last_made_runnable_time != ticks || thread_ref_release(thread))
    __builtin_trap();
  thread_continue_t continuation = thread->continuation;
  thread->continuation = NULL;
  thread->started = TRUE;
  boot_thread = thread;
  BootCpuData.cpu_active_thread = cpu.active_thread = thread;
  uintptr_t before = physical_sp();
  continuation(thread->parameter, THREAD_AWAKENED);
  if (before != physical_sp() || !carrier_worker_live() || initialized != 3)
    __builtin_trap();
}
