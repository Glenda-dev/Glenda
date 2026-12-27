// Mach IPC for private kernel tasks. Tables have a fixed resident backing.
// No host rights are installed and no external sender can use these names.
#include <kern/task.h>
#include <kern/clock.h>
#include <mach/clock_server.h>
#include <kern/zalloc_internal.h>
#include <ipc/ipc_space.h>
#include <ipc/ipc_entry.h>
#include <ipc/ipc_object.h>

#include <ipc/ipc_port.h>
#include <kern/ipc_kobject.h>
#include <sys/event.h>
#include <klist.inc>
extern zone_id_t carrier_zone_reserve(const char *, vm_size_t, unsigned,
                                      zone_id_t);
extern bool carrier_zone_contains(zone_id_t, uintptr_t);
zone_id_t carrier_ipc_space_id;
static zone_id_t tables;
enum { table_bytes = sizeof(struct ipc_entry) * IPC_ENTRY_TABLE_MIN };

// Only private task/thread controls are registered. No external send
// capabilities, no-senders notifications or mutable labels are supported.
static const struct ipc_kobject_ops private_types[] = {
    {.iko_op_type = IKOT_TASK_NAME, .iko_op_name = "IKOT_TASK_NAME"},
    {.iko_op_type = IKOT_TASK_CONTROL, .iko_op_name = "IKOT_TASK_CONTROL"},
    {.iko_op_type = IKOT_THREAD_CONTROL, .iko_op_name = "IKOT_THREAD_CONTROL"},
};

static void carrier_kobject_types(void) {
  for (unsigned i = 0; i < sizeof(private_types) / sizeof(private_types[0]);
       ++i)
    ipc_kobject_register_startup(&private_types[i]);
}
STARTUP(MACH_IPC, STARTUP_RANK_FIRST, carrier_kobject_types);

void carrier_ipc_zones(void) {
  if (carrier_ipc_space_id || tables || ipc_space_kernel || ipc_space_reply)
    __builtin_trap();
  carrier_ipc_space_id = carrier_zone_reserve(
      "ipc spaces", sizeof(struct ipc_space), 5, ZONE_ID_ANY);
  tables =
      carrier_zone_reserve("ipc entry tables", table_bytes, 3, ZONE_ID_ANY);
  carrier_zone_reserve("ipc ports", sizeof(struct ipc_port), 10,
                       ZONE_ID_IPC_PORT);
}

ipc_entry_table_t carrier_table_alloc(void) {
  return (zalloc_id)(tables, Z_WAITOK_ZERO_NOFAIL);
}
void carrier_table_free(ipc_entry_table_t table) { (zfree_id)(tables, table); }
struct kalloc_result __kalloc_array_decode(vm_address_t array) {
  if (!carrier_zone_contains(tables, array))
    __builtin_trap();
  return (struct kalloc_result){.addr = (void *)array, .size = table_bytes};
}

#ifdef KHI_XNU_1_9
#include <ipc/ipc_policy.h>
#endif
static void check_port(ipc_port_t port, ipc_kobject_t owner,
                       ipc_object_type_t type) {
  if (!carrier_zone_contains(ZONE_ID_IPC_PORT, (uintptr_t)port) ||
      !ip_active(port) || ip_type(port) != type ||
      !ipc_policy(type)->pol_name || port->ip_receiver != ipc_space_kernel ||
      port->ip_srights || port->ip_sorights || port->ip_requests ||
      port->ip_messages.imq_msgcount ||
      !circle_queue_empty(&port->ip_messages.imq_messages) ||
      ipc_kobject_get_raw(port, type) != owner)
    __builtin_trap();
  ipc_kobject_require(port, owner, type);
}

// All rights remain private to this single physical carrier. Destruction
// requires the initial receive reference to be the only live reference,
// and neither a pending message nor any watcher or request may exist.
static void retire_port(ipc_port_t port, ipc_kobject_t owner,
                        ipc_object_type_t type) {
  check_port(port, owner, type);
  if (!SLIST_EMPTY(&port->ip_klist) ||
      os_ref_release_raw(&port->ip_object.io_references, NULL))
    __builtin_trap();
  ip_free(port);
}

void carrier_thread_ipc_drop(thread_t thread) {
  if (!thread->ipc_active)
    __builtin_trap();
#ifdef KHI_XNU_1_9
  ipc_port_t *ports = thread->t_tro->tro_ports;
#else
  ipc_port_t *ports = thread->thread_ports;
#endif
  retire_port(ports[THREAD_FLAVOR_CONTROL], thread,
              IKOT_THREAD_CONTROL);
  ports[THREAD_FLAVOR_CONTROL] = IP_NULL;
  thread->ipc_active = false;
}

static mach_port_name_t private_name(ipc_space_t space) {
  mach_port_name_t name;
  ipc_entry_t entry;
  if (ipc_entries_hold(space, 1) != KERN_SUCCESS ||
      ipc_entry_claim(space, IPC_OBJECT_NULL, &name, &entry) != KERN_SUCCESS)
    __builtin_trap();
  entry->ie_bits |= MACH_PORT_TYPE_DEAD_NAME | 1;
  ipc_entry_modified(space, name, entry);
  if (ipc_entry_lookup(space, name) != entry)
    __builtin_trap();
  return name;
}

#include <ipc/ipc_right.h>
#include <ipc/port.h>
#include <khi_rights.inc>

// A owns a name while blocked on disk. Before B allocates its own name,
// the same integer must not resolve in B. Names are never exported.
bool carrier_private_right(task_t task, unsigned id, unsigned resumes) {
  static mach_port_name_t names[2];
  ipc_space_t space = task->itk_space;
  mach_port_type_t type = 0;
  mach_port_urefs_t refs = 0;
  if (id > 1 || resumes > 1 || task != get_threadtask(current_thread()) ||
      !task->active || !space || space->is_task != task)
    return false;
  if (!resumes) {
    if (names[id] || (id && (!names[0] ||
        mach_port_type(space, names[0], &type) != KERN_INVALID_NAME)))
      return false;
    ipc_space_lock(space);
    names[id] = private_name(space);
    ipc_space_unlock(space);
    if (mach_port_mod_refs(space, names[id], MACH_PORT_RIGHT_DEAD_NAME, 1))
      return false;
  }
  mach_port_name_t name = names[id];
  if (mach_port_type(space, name, &type) || type != MACH_PORT_TYPE_DEAD_NAME ||
      mach_port_get_refs(space, name, MACH_PORT_RIGHT_SEND, &refs) || refs ||
      mach_port_mod_refs(space, name, MACH_PORT_RIGHT_DEAD_NAME, -3) != KERN_INVALID_VALUE ||
      mach_port_get_refs(space, name, MACH_PORT_RIGHT_DEAD_NAME, &refs) || refs != 2)
    return false;
  if (!resumes)
    return true;
  if (mach_port_mod_refs(space, name, MACH_PORT_RIGHT_DEAD_NAME, -2) ||
      mach_port_type(space, name, &type) != KERN_INVALID_NAME ||
      mach_port_get_refs(space, name, MACH_PORT_RIGHT_DEAD_NAME, &refs) != KERN_INVALID_NAME)
    return false;
  names[id] = MACH_PORT_NULL;
  return true;
}

void carrier_ipc_check(task_t a, task_t b) {
  ipc_space_t x = a->itk_space, y = b->itk_space;
  if (x == y || x->is_task != a || y->is_task != b)
    __builtin_trap();
  check_port(a->itk_task_ports[TASK_FLAVOR_CONTROL], a, IKOT_TASK_CONTROL);
  check_port(b->itk_task_ports[TASK_FLAVOR_CONTROL], b, IKOT_TASK_CONTROL);
  check_port(kernel_task->itk_task_ports[TASK_FLAVOR_NAME], kernel_task,
             IKOT_TASK_NAME);
  ipc_space_lock(x);
  ipc_space_lock(y);
  // A private dead-name right must not be visible through the other
  // namespace, nor through its old generation after reallocation.
  mach_port_name_t first = private_name(x);
  if (ipc_entry_lookup(y, first))
    __builtin_trap();
  ipc_entry_dealloc(x, IPC_OBJECT_NULL, first, ipc_entry_lookup(x, first));
  mach_port_name_t next = private_name(x);
  if (first == next || ipc_entry_lookup(x, first))
    __builtin_trap();
  ipc_entry_dealloc(x, IPC_OBJECT_NULL, next, ipc_entry_lookup(x, next));
  ipc_space_unlock(y);
  ipc_space_unlock(x);
}

void carrier_ipc_drop(task_t task) {
  ipc_space_t space = task->itk_space;
  if (space->is_task != task || space->is_table_free != IPC_ENTRY_TABLE_MIN - 1)
    __builtin_trap();
  retire_port(task->itk_task_ports[TASK_FLAVOR_CONTROL], task,
              IKOT_TASK_CONTROL);
  retire_port(task->itk_task_ports[TASK_FLAVOR_NAME], task, IKOT_TASK_NAME);
  task->itk_task_ports[TASK_FLAVOR_CONTROL] = IP_NULL;
  task->itk_task_ports[TASK_FLAVOR_NAME] = IP_NULL;
  task->ipc_active = false;
  space->is_task = TASK_NULL;
  task->itk_space = IS_NULL;
  ipc_space_terminate(space);
  ipc_space_release(space);
  if (carrier_zone_contains(carrier_ipc_space_id, (uintptr_t)space))
    __builtin_trap();
}

bool carrier_ipc_drained(void) {
  return zone_count_allocated(&zone_array[ZONE_ID_IPC_PORT]) == 4 &&
         zone_count_allocated(&zone_array[carrier_ipc_space_id]) == 3 &&
         zone_count_allocated(&zone_array[tables]) == 1;
}

extern struct clock clock_list[];
bool carrier_clock_service(uint64_t ticks, uint32_t hz) {
  clock_t system = &clock_list[SYSTEM_CLOCK];
  mach_timespec_t when;
  if (!hz || !system->cl_ops || !system->cl_service ||
      clock_list[CALENDAR_CLOCK].cl_ops || clock_list[CALENDAR_CLOCK].cl_service ||
      clock_get_time(CLOCK_NULL, &when) != KERN_INVALID_ARGUMENT ||
      clock_get_time(system, &when) != KERN_SUCCESS)
    return false;
  check_port(system->cl_service, system, IKOT_CLOCK);
  return when.tv_sec == ticks / hz &&
         when.tv_nsec == ((ticks % hz) * NSEC_PER_SEC) / hz;
}
