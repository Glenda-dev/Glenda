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
const char version[] = "XNU 12377.121.6 KHI ARM64";
// Source release coordinates, not a Darwin userland version.
const int version_major = 12377, version_minor = 121;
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

static void carrier_cpu_init(void) {
  SCHED(processor_init)(&cpu);
  initialized = 1;
}
STARTUP(PERCPU, STARTUP_RANK_FIRST, carrier_cpu_init);

static void carrier_time_init(void) {
  if (initialized != 1 || !boot_thread)
    return;
  clock_timebase_init();
  if (!std_quantum)
    return;
  initialized = 2;
}
STARTUP(SCHED, STARTUP_RANK_SECOND, carrier_time_init);

extern void carrier_ipc_check(task_t a, task_t b);
extern bool carrier_restartable_ready(void);
extern uint64_t host_statistics_time_window;
extern bool panic_on_exception_triage;
void carrier_start_scheduling(void) {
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
