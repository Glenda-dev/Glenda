"""Apply the single carrier machine configuration to temporary XNU files.

The unadapted kernel_bootstrap and task_create_internal sources are also
compiled separately for the bootstrap dependency inventory. No source
checkout is changed. Only parentless private tasks are admitted.
"""
from pathlib import Path
import sys
import os
legacy = os.environ.get("KHI_XNU") == "xnu-12377.1.9"

work = Path(sys.argv[1])
def once(src, old, new):
    if src.count(old) != 1:
        raise ValueError(f"source drift near {old}")
    return src.replace(old, new)

def span(src, first, last, new):
    start = src.index(first)
    return src[:start] + new + src[src.index(last, start):]

def body(src, name):
    i = src.index("\n"+name+"(")
    return src[i:src.index("\n}", i)+2]

# Keep the ARM bootstrap's scale setup, VM and real STARTUP dispatch, PCB,
# clock, and task bringup. The supervisor has already bound KHI devices
# and installed the real mapping. BSD/IOKit, code signing, daemons and
# load_context are unavailable; do not enter those phases.
orig = (work/"startup.c").read_text()
if legacy:
    # No iBoot arguments and no mutable text in either KHP mapping.
    orig = once(orig, "\tstatic_if_init(PE_boot_args());", "")
boot = body(orig, "kernel_bootstrap")
s = span(boot, "\tchar            namep", "\tprintf(", "")
s = span(s, "#if CONFIG_ATM", "\tkernel_startup_initialize_upto(STARTUP_SUB_OSLOG)", "")
if legacy:
    s = span(s, "#if CONFIG_UBSAN_MINIMAL", '\tkernel_bootstrap_log("sched_init")', "")
    s = span(s, "#if CONFIG_MACF", "\tkernel_startup_initialize_upto(STARTUP_SUB_MACH_IPC)",
             "\textern void carrier_time_init(void);\n\tcarrier_time_init();\n")
else:
    s = span(s, "#if CONFIG_UBSAN_MINIMAL", "\tkernel_startup_initialize_upto(STARTUP_SUB_MACH_IPC)", "")
s = span(s, "\t/*", '\tkernel_bootstrap_log("thread_machine_init_template")', "")
s = span(s, "\t/*", '\tkernel_bootstrap_log("task_init")', "")
# Skip workqueues, turnstiles and page workers until their owners exist.
late = s.index('\tkernel_bootstrap_log("workq_init")')
resume = s.index('\tkernel_bootstrap_log("mach_init_activity_id")', late)
# Preserve creation, startup priority and runnable timestamp. The kernel
# continuation stays on its own approved KHI stack; no physical SP switch.
worker = s.index('\tkernel_bootstrap_log("kernel_thread_create")', resume)
s = s[:late] + s[resume:s.index("#if CONFIG_SCHED_SFI", resume)] + """
	extern void carrier_kernel_continue(void *, wait_result_t);
	extern void carrier_load_context(thread_t);
""" + s[worker:]
s = once(s, "(thread_continue_t)kernel_bootstrap_thread", "carrier_kernel_continue")
s = span(s, "\tthread_set_thread_name(thread,", '\tkernel_bootstrap_log("load_context - done")', "")
s = s[:s.index("\tload_context(thread);")] + "\tcarrier_load_context(thread);\n}"
orig = once(orig, boot, s)
orig = once(orig, "\tbsd_scale_setup(scale);", "\tif (scale) __builtin_trap();")
# Run the original bootstrap thread's bind, clock-service and unbind
# phases on the sole worker. Idle, maintenance and BSD are not available.
phase = body(orig, "kernel_bootstrap_thread")
s = span(phase, "#if HAS_UPSI_FAILURE_INJECTION", '\tkernel_bootstrap_thread_log("thread_bind")', "")
s = once(s, "\tsuspend_cluster_powerdown();", "")
s = span(s, "\t/*", '\tkernel_bootstrap_thread_log("clock_service_create")', """	if (current_thread()->bound_processor != processor)
		__builtin_trap();

""")
s = span(s, "\t/*", "\tthread_bind(PROCESSOR_NULL);", "")
s = s[:s.index("\tresume_cluster_powerdown();")] + """	if (current_thread()->bound_processor)
		__builtin_trap();
}"""
orig = once(orig, phase, s)
orig += "\nvoid carrier_bootstrap_services(void) { kernel_bootstrap_thread(); }\n"
(work/"khi_startup.c").write_text(orig)

# Keep task_t, unique IDs, queue and reference counts, policy, accounting
# fields, priority selection, machine and IPC initialization in task.c.
# No inherited BSD process, memory fork, credentials or coalition services.
orig = Path("osfmk/kern/task.c").read_text()
init = body(orig, "task_init")
s = span(init, "\tif (max_task_footprint_mb", "\ttask_ref_init();", "")
# The KHI machine has no preceding BSD proc. Wire the actual XNU zone
# before task_create_internal initializes its first (kernel) task.
s = span(s, "\tkernproc =", "\t/*", """	extern task_t carrier_task_alloc(unsigned);
	kernel_task = carrier_task_alloc(0);

""")
# Both versions finish the admitted path after kernel task creation.
last = '\t\tpanic("task_init");\n\t}'
s = s[:s.index(last) + len(last)] + "\n}"
orig = once(orig, init, s)
create = body(orig, "task_create_internal")
s = once(create, "\tnew_task = child_task;", """	if (parent_task || proc_ro || parent_coalitions || inherit_memory ||
	    !is_64bit || !is_64bit_data || t_flags || t_flags_ro ||
	    t_procflags || t_returnwaitflags || !child_task || child_task->active)
		return KERN_NOT_SUPPORTED;
	new_task = child_task;""")
s = span(s, "\tledger = ledger_instantiate", "\tlck_mtx_init(&new_task->lock", """	extern vm_map_t carrier_task_map(task_t);
	new_task->map = carrier_task_map(new_task);
	if (new_task->map == VM_MAP_NULL)
		return KERN_RESOURCE_SHORTAGE;

""")
s = span(s, "#if CONFIG_MACF", "\tmachine_task_init(", "")
s = once(s, "\trecount_task_init(&new_task->tk_recount);", "")
s = span(s, "\tnew_task->task_shared_region_slide" if legacy else "\tstruct task_token_data *tokens;", "\tnew_task->corpse_vmobject_list", """	ipc_task_init(new_task, parent_task);

""")
s = span(s, "\tnew_task->task_io_stats = kalloc_data", "\tbzero(&(new_task->cpu_time_eqos_stats)", "")
s = span(s, "\tcounter_alloc(&(new_task->pageins))", "\tif (parent_task != NULL && (t_flags & TF_CORPSE_FORK))", "")
s = span(s, "#if CONFIG_COALITIONS", "\tif (parent_task != TASK_NULL)", "")
s = span(s, "\tlck_mtx_lock(&tasks_threads_lock);", "\tqueue_enter(&tasks,", """	extern void carrier_tasks_lock(void);
	extern void carrier_tasks_unlock(void);
	carrier_tasks_lock();
""")
s = span(s, "\tif (tasks_suspend_state)", "\treturn KERN_SUCCESS;", """	if (tasks_suspend_state) __builtin_trap();
	carrier_tasks_unlock();

""")
orig = once(orig, create, s)
# Hold only off-core, started threads while the KHI activation owns the
# task list. No BSD workqueue, tracing, or suspension statistics are bound.
for name in ("task_hold_locked", "task_release_locked"):
    old = body(orig, name)
    s = once(old, "void *bsd_info = get_bsdtask_info(task);", """
	extern void carrier_control_lock(thread_t);
	extern void carrier_control_unlock(thread_t);""")
    s = span(s, "\tKDBG_RELEASE" if name == "task_hold_locked" else "\tif (bsd_info)", "\tqueue_iterate", "")
    s = s[:s.index("\n\t}", s.index("queue_iterate"))+3]
    s = s.replace("thread_mtx_", "carrier_control_")
    s += "\n\treturn true;\n}" if name == "task_hold_locked" else "\n}"
    orig = once(orig, old, s)
# The single-thread task can terminate only itself at a continuation
# boundary. Its private IPC namespace and VM pages are drained by the
# machine after the active->terminated list transfer.
old = body(orig, "task_terminate_internal")
s = span(old, "\tthread_t", "\tif (!task->active)", """	thread_t thread;
	if (!task || task == kernel_task || task != get_threadtask(current_thread()) ||
	    task->thread_count != 1 || task->active_thread_count != 1)
		return KERN_NOT_SUPPORTED;

""")
s = span(s, "\t\ttask_unlock(task);", "\t\treturn KERN_FAILURE;", "")
s = span(s, "\t\treturn KERN_FAILURE;", "\tbool first_suspension", """		return KERN_FAILURE;
	}
	if (task->suspend_count) return KERN_NOT_SUPPORTED;
""")
s = span(s, "\tipc_task_disable(task);", "\tqueue_iterate(&task->threads,", "")
s = once(s, "\t\tthread_terminate_internal(thread);", """		if (thread_terminate_internal(thread) != KERN_SUCCESS) __builtin_trap();""")
s = span(s, "#ifdef MACH_BSD", "\tqueue_remove(&tasks,", "")
s = s[:s.index("\tlck_mtx_unlock(&tasks_threads_lock);")] + "\treturn KERN_SUCCESS;\n}"
orig = once(orig, old, s)
# Retain all three task releases and the final unhook from the upstream
# terminated list. This task has no BSD proc or importance donation.
old = body(orig, "task_deallocate_internal")
s = span(old, "\tledger_amount_t", "\tif (task == TASK_NULL)", """	extern void carrier_tasks_lock(void);
	extern void carrier_tasks_unlock(void);
	extern void carrier_ipc_drop(task_t);
	extern void carrier_vm_drop(vm_map_t);
	extern void carrier_task_free(task_t);

""")
s = span(s, "#if IMPORTANCE_INHERITANCE", "\tif (refs > 0)", "")
s = span(s, "\tassert(queue_empty(&task->threads));", "\tqueue_remove(&terminated_tasks", """	if (task == kernel_task || task->active || task->active_thread_count ||
	    task->thread_count || !queue_empty(&task->threads))
		__builtin_trap();
	carrier_tasks_lock();
	if (terminated_tasks_count != 1 ||
	    queue_first(&terminated_tasks) != (queue_entry_t)task)
		__builtin_trap();
""")
s = span(s, "\tlck_mtx_unlock(&tasks_threads_lock);", "\tmachine_task_terminate(task);", """	carrier_tasks_unlock();
	if (task->task_debug) __builtin_trap();
""")
s = span(s, "\tipc_task_terminate(task);", "\ttask_ref_count_fini(task);", """	carrier_ipc_drop(task);
	carrier_vm_drop(task->map);
	task->map = NULL;
""")
last = "\ttask_ref_count_fini(task);\n"
s = s[:s.index(last) + len(last)] + "\tcarrier_task_free(task);\n}"
orig = once(orig, old, s)
(work/"khi_task.c").write_text(orig + """
bool carrier_task_hold(task_t t) { return task_hold_locked(t); }
void carrier_task_release(task_t t) { task_release_locked(t); }
""")

orig = Path("osfmk/kern/thread_act.c").read_text()
old = body(orig, "thread_set_apc_ast_locked")
s = span(old, "\tif (thread == current_thread())", "\n}", """
	if (thread == current_thread() && thread->state == TH_RUN) return;
	if (!(thread->state & TH_WAIT) ||
	    (thread->state & TH_RUN)) __builtin_trap();""")
orig = once(orig, old, s)
if legacy:
    # The caller holds the control lock and owns an already blocked thread.
    for method in ("thread_suspend", "thread_resume"):
        original = body(orig, method)
        short = once(once(original, "thread_mtx_lock(thread);", ""), "thread_mtx_unlock(thread);", "")
        if method == "thread_suspend":
            short = once(short, "thread_wait(thread, FALSE);", "if (!(thread->state & TH_WAIT)) __builtin_trap();")
        orig = once(orig, original, short)
old = body(orig, "thread_hold")
s = span(old, "\t\ttask_t task", "\t\tthread_set_apc_ast", "")
s = span(s, "\t\tKDBG_RELEASE", "\n\t}", "")
orig = once(orig, old, s)
old = body(orig, "thread_release")
s = old[:old.index("\t\tif (!thread->started)")] + """		if (!thread->started || thread->suspend_parked) __builtin_trap();
	}
}"""
orig = once(orig, old, s)
old = body(orig, "act_abort")
s = once(old, "thread_depress_abort_locked(thread);",
         "if (thread->sched_flags & TH_SFLAG_DEPRESSED_MASK) __builtin_trap();")
orig = once(orig, old, s)
old = body(orig, "thread_terminate_internal")
s = once(old, "thread_mtx_lock(thread);", """extern void carrier_control_lock(thread_t);
	extern void carrier_control_unlock(thread_t);
	if (thread != current_thread() || thread->state != TH_RUN ||
	    !thread->started || thread->affinity_set || thread->suspend_parked)
		return KERN_NOT_SUPPORTED;
	carrier_control_lock(thread);""")
s = span(s, "\t\tif (thread->started)", "\n\t} else {", "")
s = span(s, "\tif (thread->affinity_set", "\treturn result;", "\tcarrier_control_unlock(thread);\n")
orig = once(orig, old, s)
(work/"khi_thread_act.c").write_text(orig)


# These private, unexported names are used to verify IPC space ownership
# only. There is no entropy service or externally accessible port API.
orig = Path("osfmk/ipc/ipc_init.c").read_text()
init = body(orig, "ipc_init")
s = once(init, "\t/* create special spaces */", """	extern void carrier_ipc_zones(void);
	carrier_ipc_zones();
""")
s = s[:s.index("\t/* initialize modules")] + "}"
(work/"khi_ipc_init.c").write_text(once(orig, init, s))

orig = Path("osfmk/ipc/ipc_space.c").read_text()
orig = once(orig, "static ZONE_DEFINE_TYPE(ipc_space_zone, \"ipc spaces\",\n    struct ipc_space, ZC_ZFREE_CLEARMEM);",
            """extern zone_id_t carrier_ipc_space_id;
extern ipc_entry_table_t carrier_table_alloc(void);
extern void carrier_table_free(ipc_entry_table_t);""")
orig = once(orig, "zalloc_flags(ipc_space_zone, Z_WAITOK | Z_ZERO | Z_NOFAIL)", "(zalloc_id)(carrier_ipc_space_id, Z_WAITOK_ZERO_NOFAIL)")
orig = once(orig, "zfree(ipc_space_zone, space);", "zfree_id(carrier_ipc_space_id, space);")
orig = once(orig, "#define NUM_SEQ_ENTRIES 8", "#define NUM_SEQ_ENTRIES IPC_ENTRY_TABLE_MIN")
orig = once(orig, "which = random_bool_gen_bits(&space->is_prng,\n\t\t\t    space->is_entropy, IS_ENTROPY_CNT, 1);", "__builtin_trap();")
orig = once(orig, "\trandom_bool_init(&space->is_prng);", "")
orig = once(orig, "ipc_entry_table_alloc_by_count(IPC_ENTRY_TABLE_MIN,\n\t    Z_WAITOK | Z_ZERO | Z_NOFAIL)", "carrier_table_alloc()")
orig = once(orig, "while (is_growing(space)) {\n\t\tis_write_sleep(space);\n\t}", "if (is_growing(space)) __builtin_trap();")
orig = orig.replace("ipc_right_terminate(space, name, entry);", "__builtin_trap();")
orig = once(orig, "\tipc_space_retire_table(table);", "\tcarrier_table_free(table);")
(work/"khi_ipc_space.c").write_text(orig)

orig = Path("osfmk/ipc/ipc_entry.c").read_text()
orig = span(orig, "\troll_bits = random_bool_gen_bits", "\troll_bits <<=", "\troll_bits = 0;\n")
modified = body(orig,"ipc_entry_modified")
s = modified[:modified.index("\tKERNEL_DEBUG_CONSTANT(")] + "}"
(work/"khi_ipc_entry.c").write_text(once(orig,modified,s))

# Carrier tasks are created with preapproved thread/PCB records, not the
# BSD uthread tail. The physical init thread remains the real boot carrier.
orig = Path("osfmk/kern/thread.c").read_text()
# No BSD uthread tail. Keep the actual STARTUP descriptor and native
# thread zone allocation, then give it fixed backing during ZALLOC.
orig = once(orig, "size += roundup(uthread_size, _Alignof(struct thread));", "")
orig = once(orig, "ZC_SEQUESTER | ZC_ZFREE_CLEARMEM, ZONE_ID_THREAD, NULL);",
            """ZC_SEQUESTER | ZC_ZFREE_CLEARMEM, ZONE_ID_THREAD, NULL);
	extern void carrier_thread_zone_wire(zone_t, vm_size_t);
	carrier_thread_zone_wire(thread_zone, size);""")
# CPU-limit warnings depend on BSD exception delivery. The admitted
# thread ledger has an infinite limit and no warning callback.
if legacy:
    orig = span(orig, "\tif (ledger_set_callback(t, idx,", "\tthread_ledgers.cpu_time = idx;", "")
else:
    orig = once(orig, 'LEDGER_ENTRY_CALLBACK("cpu_time", "sched", "ns", LFEAT_REFILL,\n    thread_cpu_time_usage_exceeded, NULL)',
                'LEDGER_ENTRY("cpu_time", "sched", "ns", LFEAT_REFILL)')
create = body(orig, "thread_create_internal")
s = span(create, "\tnew_thread = zalloc_flags", "\tif (__improbable(current_thread() == &init_thread))", """	extern thread_t carrier_thread_storage(task_t);
	extern void carrier_tasks_lock(void);
	extern void carrier_kernel_continue(void *, wait_result_t);
	if (!parent_task || options || !continuation || !out_thread ||
	    parent_task->thread_count || parent_task->max_priority <= MAXPRI_THROTTLE)
		return KERN_NOT_SUPPORTED;
	if ((parent_task == kernel_task) != (current_thread() == &init_thread) ||
	    (parent_task == kernel_task && (priority != MAXPRI_KERNEL ||
	    continuation != carrier_kernel_continue || parameter)))
		return KERN_NOT_SUPPORTED;
	new_thread = carrier_thread_storage(parent_task);
""")
# Retain the original init_thread copy and initial CTID handoff.
# This profile never turns its first kernel thread into a pageout daemon.
s = span(s, "\t\t/*", "\t\tfirst_thread = true;", "")
s = span(s, "\tmachine_thread_process_signature", "\tthread_lock_init", "")
# The original release stores the control port in thread_ro itself.
ro = """	extern void carrier_thread_ro_init(task_t, thread_t);
	carrier_thread_ro_init(parent_task, new_thread);
"""
ipc = ("\n" + ro + "\tipc_thread_init(parent_task, new_thread, new_thread->t_tro);\n" if legacy
       else "\tipc_thread_init(parent_task, new_thread);\n" + ro)
s = span(s, "\tipc_thread_init(", "\tnew_thread->continuation", ipc + "\n")
s = span(s, "\tnew_thread->thread_io_stats = kalloc_data", "\t/*\n\t * Fail thread creation", """	carrier_tasks_lock();
""")
s = span(s, "\t\ttask_unlock(parent_task);", "\tnew_thread->thread_id =", """		__builtin_trap();
	}

""")
s = span(s, "\tmachine_thread_inherit_taskwide(", "\t/* Instantiate a thread ledger", """	if (parent_task->task_debug || parent_task->rusage_cpu_flags ||
	    machine_thread_inherit_taskwide(new_thread, parent_task) != KERN_SUCCESS)
		__builtin_trap();
	task_reference_grp(parent_task, TASK_GRP_INTERNAL);
""")
s = once(s, "\trecount_thread_init(&new_thread->th_recount);", "")
s = span(s, "\tnew_thread->depress_timer =", "\tnew_thread->sched_mode = SCHED(initial_thread_sched_mode)", "")
s = once(s, "\tthread_group_init_thread(new_thread, parent_task);", "")
s = span(s, "\tif (parent_task->max_priority <= MAXPRI_THROTTLE)", "\tqueue_enter(&parent_task", "")
s = span(s, "\tif (task_is_a_corpse_fork(parent_task))", "\t*out_thread = new_thread;", "")
s = s[:s.index("\tif (kdebug_enable)")] + "\treturn KERN_SUCCESS;\n}"
orig = once(orig, create, s)
# CTIDs never leave this instance. Keep the existing private, unrandomized
# table mapping, and retire the early static thread entry.
orig = once(orig, "ctid_nonce = (uint32_t)early_random() & CTID_MASK;", "ctid_nonce = 0;")
worker = body(orig, "kernel_thread_create")
s = span(worker, "\ttask_unlock(task);", "\tassert(thread->kernel_stack", """	extern void carrier_tasks_unlock(void);
	extern void carrier_bind_stack(thread_t);
	carrier_tasks_unlock();
	carrier_bind_stack(thread);
""")
s = span(s, "\tif (debug_task & 1)", "\t*new_thread = thread;", "")
orig = once(orig, worker, s)

# Synchronous reaping in the serialized boot carrier. No BSD joiners, GPU,
# QoS, inspection/corpse reporting, or deferred deallocation daemon.
old = body(orig, "thread_terminate_queue_invoke")
s = span(old, "\ttask_lock(task);", "\ttask->total_runnable_time", """	if (thread->inspection || task->halting || thread == current_thread() ||
	    task->active || thread->active || task->thread_count != 1)
		__builtin_trap();

""")
s = span(s, "\ttask->task_gpu_ns", "\ttask->decompressions", "")
s = span(s, "\tthread_update_qos_cpu_time", "\tqueue_remove(&task->threads", "")
s = span(s, "\t/*", "\tqueue_remove(&threads,", "")
s = s[:s.index("\tlck_mtx_unlock(&tasks_threads_lock);")] + "}"
orig = once(orig, old, s)
(work/"inc/khi_thread.inc").write_text(orig)

# Two compact thread IDs and the boot carrier fit in slab zero.
orig = Path("osfmk/kern/compact_id.c").read_text()
grow = body(orig, "compact_id_table_grow")
orig = once(orig, grow, grow[:grow.index("{")+1]+"\n\t__builtin_trap();\n}")
for op in ["lock", "unlock"]:
    orig = once(orig, f"lck_mtx_{op}(&table->cidt_lock);",
                f"extern void carrier_ctid_{op}(void); carrier_ctid_{op}();")
(work/"khi_compact_id.c").write_text(orig)

# Private kernel ports have no host send rights, external labels, inherited
# handlers or exception delivery. Bind owners at allocation. None of the
# default host, bootstrap, MACF or CSR rights are attached to these tasks.
orig = Path("osfmk/kern/ipc_tt.c").read_text()
init = body(orig, "ipc_task_init")
s = once(init, "kr = ipc_space_create(", "if (parent) __builtin_trap();\n\tkr = ipc_space_create(")
s = s.replace("ipc_kobject_alloc_port(IKO_NULL, IKOT_TASK_", "ipc_kobject_alloc_port(task, IKOT_TASK_")
s = span(s, "#if CONFIG_CSR", "\ttask->itk_debug_control", "")
s = span(s, "#if CONFIG_MACF", "\t/* always zero-out", "")
s = span(s, "\t\tkr = host_get_host_port", "\t\ttask->itk_host", "")
s = s[:s.index("\t} else {\n\t\titk_lock(parent);")] + "\t}\n\ttask->ipc_active = true;\n}"
orig = once(orig, init, s)
init = body(orig, "ipc_thread_init")
s = span(init, "#if CONFIG_CSR", "\ttro->tro_ports" if legacy else "\tthread->thread_ports", "")
(work/"khi_ipc_tt.c").write_text(once(orig, init, s))

# The compiled-in policy array refers to services outside this profile.
# Use the original fail-closed panic callbacks on unsupported operations.
orig = Path("osfmk/ipc/ipc_policy.c").read_text()
for label in ("ipc_service_port", "ipc_bootstrap_port", "ipc_connection_port", "mk_timer_port"):
    orig = orig.replace("= "+label+"_label_dealloc,", "= no_label_free,")
(work/"khi_ipc_policy.c").write_text(orig)

# Pull the platform's exact klist constructor, without the BSD kqueue code.
orig = Path("bsd/kern/kern_event.c").read_text()
(work/"inc/klist.inc").write_text("void"+body(orig,"klist_init")+"\n")

# Only dead-name rights exist in the two task namespaces. Retain XNU's
# lock/lookup path and uref accounting. No external notifications, guard
# exceptions, port conversions or live send/receive rights are admitted.
rights = Path("osfmk/ipc/ipc_right.c").read_text()
ports = Path("osfmk/ipc/mach_port.c").read_text()
lookup = body(rights, "ipc_right_lookup_write")
info = body(rights, "ipc_right_info")
info = span(info, "\tif (bits & MACH_PORT_TYPE_RECEIVE)", "\ttype |= IE_BITS_TYPE(bits);", """
    is_write_unlock(space);
    if (IE_BITS_TYPE(bits) != MACH_PORT_TYPE_DEAD_NAME || port != IP_NULL ||
        request != IE_REQ_NONE) {
        *typep = MACH_PORT_TYPE_NONE;
        return KERN_NOT_SUPPORTED;
    }
""")
delta = body(rights, "ipc_right_delta")
delta = span(delta, "\tipc_port_t port = IP_NULL;", "\t\tassert(IE_BITS_TYPE(bits) == MACH_PORT_TYPE_DEAD_NAME);", """
    ipc_entry_bits_t bits = entry->ie_bits;
    mach_port_urefs_t urefs;
    if (right != MACH_PORT_RIGHT_DEAD_NAME ||
        IE_BITS_TYPE(bits) != MACH_PORT_TYPE_DEAD_NAME || entry->ie_object ||
        entry->ie_request != IE_REQ_NONE) {
        is_write_unlock(space);
        return KERN_NOT_SUPPORTED;
    }
""")
delta = delta[:delta.index("\t\tif (port_to_release != IP_NULL)")] + """
    return KERN_SUCCESS;
invalid_value:
    is_write_unlock(space);
    return KERN_INVALID_VALUE;
}"""
modify = once(body(ports, "mach_port_mod_refs"),
              "\t\tmach_port_guard_exception(name, 0, kGUARD_EXC_INVALID_NAME);", "")
(work/"inc/khi_rights.inc").write_text("\n".join("kern_return_t"+fn for fn in
    (lookup, info, delta, modify, body(ports, "mach_port_type"), body(ports, "mach_port_get_refs"))))

# Keep the non-user CPSR rejection that ARM64 status.c calls on restore.
routines = Path("osfmk/arm64/machine_routines.c").read_text()
(work/"inc/khi_cpsr.inc").write_text("void" + body(routines, "ml_panic_on_invalid_new_cpsr") + "\n")

# Preserve the upstream template layout, lookup, reference lifecycle and
# allocation initialization. Only the non-scalable per-thread zone is wired.
orig = Path("osfmk/kern/ledger.c").read_text()
orig = once(orig, "#include <vm/pmap.h>", "#include <vm/pmap.h>\n#include <kern/zalloc_internal.h>")
if legacy:
    import ledger19
    orig = ledger19.adapt(orig, span, once, body)
else:
    orig = once(orig, "assert(!lt->lt_size);", """
    if (lt != &thread_ledger_template || lt->lt_size || options != LEDGER_TPL_NONE)
        __builtin_trap();
""")
    orig = once(orig, "lt->lt_zone = zone_create(lt->lt_name, offset, ZC_NONE);", """
        extern zone_t carrier_thread_ledger_zone(const char *, vm_size_t);
        lt->lt_zone = carrier_thread_ledger_zone(lt->lt_name, offset);
""")
    orig = once(orig, "ledger = zalloc_flags(lt->lt_zone, Z_WAITOK_ZERO_NOFAIL);",
                "ledger = (zalloc_id)(zone_index(lt->lt_zone), Z_WAITOK_ZERO_NOFAIL);")
    orig = once(orig, "zfree(lt->lt_zone, ledger);", "zfree_id(zone_index(lt->lt_zone), ledger);")
    # The carrier owns the explicit unsupported interrupt charging path.
    orig = once(orig, body(orig, "ledger_credit_sched"), "\nledger_credit_sched(thread_t, ledger_t, ledger_entry_id_t, ledger_amount_t);")
(work/"khi_ledger.c").write_text(orig + '\n#include "ledger.h"\n')

# task_require() normally checks the BSD proc prefix. Validate the task
# itself against its live zone slot on this proc-less release profile.
orig = Path("osfmk/kern/task_ref.c").read_text()
release = orig.index("#else /* DEVELOPMENT || DEBUG */")
section = orig[release:]
f = body(section, "task_reference_grp")
g = once(f, "task_require(task);", """extern void carrier_task_require(task_t);
	carrier_task_require(task);""")
(work/"khi_task_ref.c").write_text(orig[:release] + once(section, f, g))

# The boot carrier creates one fixed kernel thread and two timeshare threads.
# Reject changes to live/current threads before touching their state.
orig = Path("osfmk/kern/sched_prim.c").read_text()
pri = body(orig, "set_sched_pri")
s = span(pri, "\tbool is_current_thread", "\tint16_t old_priority", """	if (thread == current_thread() || (thread->state & TH_RUN) ||
	    thread_get_runq(thread) != PROCESSOR_NULL ||
	    thread->sched_mode != (get_threadtask(thread) == kernel_task ? TH_MODE_FIXED : TH_MODE_TIMESHARE) ||\n\t    options != SETPRI_DEFAULT)
		__builtin_trap();

""")
s = span(s, "\tif (is_current_thread)", "\tthread->sched_pri = new_priority;", "")
s = s[:s.index("\tif (removed_from_runq)")] + "}"
orig = once(orig, pri, s)
# This CPU owns the sole DualQ. There is no processor placement, remote
# IPI, or handoff. Keep dispatch after the standard wait transition.
run = body(orig, "thread_setrun")
s = span(run, "\tprocessor_t", "\tassert((thread->state", """	processor_t processor = current_processor();
	if (!processor || thread == current_thread() ||
	    thread->state != TH_RUN || thread_get_runq(thread) != PROCESSOR_NULL ||
	    thread->bound_processor != PROCESSOR_NULL || thread->sched_mode != TH_MODE_TIMESHARE ||
	    options != (SCHED_PREEMPT | SCHED_TAILQ))
		__builtin_trap();

""")
s = s[:s.index("\tif (SCHED(can_update_priority)")] + """	if (SCHED(can_update_priority)(thread))
		__builtin_trap();
	thread->chosen_processor = processor;
	SCHED(processor_enqueue)(processor, thread, options);
}"""
(work/"khi_sched_prim.c").write_text(once(orig, run, s))

orig = Path("osfmk/kern/priority.c").read_text()
base = body(orig, "sched_set_thread_base_priority")
s = once(base, "\tassert(priority >= MINPRI);", """	if (thread == current_thread() ||\n\t    thread->sched_mode != (get_threadtask(thread) == kernel_task ? TH_MODE_FIXED : TH_MODE_TIMESHARE) ||
	    (thread->state & TH_RUN) || thread_get_runq(thread) != PROCESSOR_NULL ||
	    priority < MINPRI || priority >= BASEPRI_RTQUEUES)
		__builtin_trap();
	assert(priority >= MINPRI);""")
# The perfcontrol callback only applies to the current thread.
s = span(s, "\t/*\n\t * Currently the perfcontrol_attr", "#if !CONFIG_SCHED_CLUTCH", "")
s = once(s, "\tuint64_t ctime = 0;", "\tuint64_t ctime __unused = 0;")
(work/"khi_priority.c").write_text(once(orig, base, s))

# The only admitted FIFO is IRQ-safe, private and has no timeout or set.
orig = Path("osfmk/kern/waitq.c").read_text()
wait = body(orig, "waitq_assert_wait64_locked")
s = once(wait, "\tuintptr_t eventmask;", """	if (waitq_type(waitq) != WQT_QUEUE || !waitq_irq_safe(waitq) ||
	    wait_event == NO_EVENT64 || thread != current_thread() ||
	    interruptible != THREAD_ABORTSAFE || deadline || leeway || urgency)
		__builtin_trap();""")
s = span(s, "\t/*\n\t * early-out", "\t/* lock the thread now", """	safeq = waitq.wq_q;

""")
s = span(s, "\t\tif (deadline != 0)", "\t\twaitq_stats_count_wait", "")
s = span(s, "\t/* update the inheritor", "\tsplx(s);", "")
orig = once(orig, wait, s)
pull = body(orig, "waitq_pull_thread_locked")
s = span(pull, "\tuint32_t ticket;", "\twaitq_thread_remove(safeq, thread);", """	if (waitq_type(waitq) != WQT_QUEUE || !waitq_irq_safe(waitq) ||
	    !waitq_same(waitq, thread->waitq))
		return false;
	safeq = waitq.wq_q;
	if (!waitq_lock_try(safeq))
		return false;
""")
(work/"inc/khi_waitq.inc").write_text(once(orig, pull, s))

# Use the original ARM64 flavor dispatchers. Reject state outside the
# continuation contract before debug or platform-specific allocation.
orig = Path("osfmk/arm64/status.c").read_text()
for name in ("machine_thread_get_state", "machine_thread_set_state"):
    old = body(orig, name)
    # Keep the original case bodies. No 32-bit conversion, debug
    # register allocator or arbitrary vector flavor is linked.
    gpr = old[old.index("\tcase ARM_THREAD_STATE64:"):old.index("#endif\n\tcase ARM_EXCEPTION_STATE:")]
    start = old.index("\tcase ARM_NEON_STATE64:")
    neon = old[start:old.index("\n\t}", start)+3]
    s = span(old, "\tcase ", "\tdefault:", gpr + "#ifdef KHI_SIMD\n" + neon + "\n#endif\n")
    s = once(s, "\tdefault:\n\t\treturn KERN_INVALID_ARGUMENT;",
             "\tdefault:\n\t\treturn KERN_NOT_SUPPORTED;")
    orig = once(orig, old, s)
(work/"khi_status.c").write_text(orig)

# KHI only supplies a monotonic source. Its clock is already initialized
# and does not need the platform timer/interrupt hooks.
orig = Path("osfmk/kern/clock_oldops.c").read_text()
orig = once(orig, ".c_init     = rtclock_init,", ".c_init     = NULL,")
orig = once(orig, ".cl_ops     = &calend_ops,", ".cl_ops     = NULL,")
(work/"khi_clock_oldops.c").write_text(orig)
orig = Path("osfmk/arm/rtclock.c").read_text()
(work/"inc/khi_system_time.inc").write_text("void" + body(orig, "clock_get_system_nanotime") + "\n")
