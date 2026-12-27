#!/usr/bin/env bash
# Build the ARM64 XNU bootstrap profile for a single KHI carrier.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
out=$(realpath -m "${1:?usage: build.sh OUT [XNU_SOURCE [MIG]]}")
version=${KHI_XNU:-xnu-12377.121.6}
case "$version" in
    xnu-12377.121.6) revision=ac9718fb1af618d5ce8678d0dc6e8a58f252216f ;;
    xnu-12377.1.9) revision=f6217f891ac0bb64f3d375211650a4c1ff8ca1ea ;;
    *) echo "unsupported KHI_XNU: $version" >&2; exit 1 ;;
esac
export KHI_XNU="$version"
src=$(realpath "${2:-$root/target/v1/src/$version}")
mig=$(realpath "${3:-$root/target/v1/mig/bin/mig}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out" "$work/inc"/{mach,device,san,TrustCache}
cd "$src"
[[ "$(git rev-parse HEAD)" == "$revision" ]] || { echo "expected $version" >&2; exit 1; }
git diff --quiet HEAD -- osfmk bsd libkern pexpert EXTERNAL_HEADERS san iokit || {
    echo 'modified upstream kernel sources' >&2; exit 1;
}
if [[ "$version" == xnu-12377.1.9 ]]; then
    # The frozen build must not pick up locally added headers.
    extra=$(git ls-files --others -- osfmk bsd libkern pexpert EXTERNAL_HEADERS san iokit)
    [[ -z "$extra" ]] || { echo 'untracked frozen kernel sources' >&2; exit 1; }
fi
ln -s "$src/osfmk" "$work/inc/System"
for file in san/{memory,coverage}/*.h; do ln -s "$src/$file" "$work/inc/san/"; done
for option in mach_assert debug mach_ldebug development mach_kdp mach_debug; do
    echo "#define ${option^^} 0" > "$work/inc/$option.h"
done
echo '#define RELEASE 1' > "$work/inc/release.h"
# VMAPPLE without PPL does not use the TrustCache API, despite its
# unconditional include. Never enable a protected monitor in this build.
cat >"$work/inc/TrustCache/API.h" <<'HEADER'
#if CONFIG_SPTM || XNU_MONITOR || PMAP_CS
#error This port cannot host a protected monitor
#endif
HEADER
for name in processor processor_set thread_act mach_host task host_priv resource_notify \
        mach_vm vm_map clock clock_reply mach_notify vm32_map memory_entry restartable \
        exc mach_exc mach_eventlink mach_test_upcall mach_port mach_voucher; do
    "$mig" -arch arm64 -target arm64-apple-macos26 -Iosfmk -Ibsd -DKERNEL -DKERNEL_SERVER=1 \
        -DMACH_KERNEL_PRIVATE -header "$work/inc/mach/$name.h" -sheader "$work/inc/mach/${name}_server.h" \
        -user /dev/null -server /dev/null "osfmk/mach/$name.defs"
done
"$mig" -arch arm64 -target arm64-apple-macos26 -Iosfmk -Ibsd -DKERNEL -DKERNEL_SERVER=1 \
    -DMACH_KERNEL_PRIVATE -header "$work/inc/device/device.h" -sheader "$work/inc/device/device_server.h" \
    -user /dev/null -server /dev/null osfmk/device/device.defs
for name in task exc mach_exc; do
    "$mig" -arch arm64 -target arm64-apple-macos26 -Iosfmk -Ibsd -DKERNEL -DKERNEL_USER=1 \
        -DMACH_KERNEL_PRIVATE -header "$work/${name}_client.h" -user /dev/null -server /dev/null "osfmk/mach/$name.defs"
done
flags=("-ffile-prefix-map=$work=/xnu-khi" "-ffile-prefix-map=$src=/xnu" "-ffile-prefix-map=$root=/glenda"
    --target=arm64-apple-macos26.0 -emit-llvm -ffreestanding -fno-stack-protector -ffunction-sections
    -fdata-sections -fpie -mgeneral-regs-only -ffixed-x18 -Wno-unknown-attributes -Wno-ignored-attributes
    -Wno-nullability-completeness -Wno-nullability-extension -mno-outline-atomics -std=gnu17
    -fblocks -fms-extensions -fno-builtin -DKERNEL -DKERNEL_PRIVATE -DXNU_KERNEL_PRIVATE
    -DMACH_KERNEL_PRIVATE -DOSFMK_KERNEL_PRIVATE -DPRIVATE -DMACH -DARM64_BOARD_CONFIG_VMAPPLE
    -DARM64 -Darm64 -D__ARM64__ -DLP64 -DPAGE_SIZE_FIXED -DVM_KERNEL_LINK_ADDRESS=0xfffffffec0000000ULL
    -D__API__=v4 -DMACH_BSD -DXNU_TARGET_OS_OSX -DCONFIG_SCHED_TIMESHARE_CORE -DCONFIG_DUALQ
    -DCONFIG_COALITIONS -DCONFIG_BLOCKS -DCONFIG_ATM -DCONFIG_MACF -DCONFIG_TELEMETRY
    -DCONFIG_IPC_TABLE_REQUEST_SIZE_MAX=2097152 -DCONFIG_IPC_KERNEL_MAP_SIZE=64 -DCONFIG_IPC_TABLE_ENTRIES_SIZE_MAX=7340032
    -DIMPORTANCE_INHERITANCE -DCONFIG_MEMORYSTATUS -DCONFIG_DEFERRED_RECLAIM
    -I"$work/inc" -Iosfmk -Ibsd -Iosfmk/libsa -Ilibkern -Ipexpert -Iiokit -IEXTERNAL_HEADERS
    -I. -include "$root/runtime/xnu/config.h" -O2)
case ${KHI_SIMD:-0} in
    0) ;;
    1) flags+=(-DKHI_SIMD) ;;
    *) echo 'KHI_SIMD must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_REMAP:-0} in
    0) ;;
    1) flags+=(-DKHI_REMAP) ;;
    *) echo 'KHI_REMAP must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_PREEMPT:-0} in
    0) ;;
    1) [[ ${KHI_PRODUCERS:-0} == 1 ]] || { echo 'KHI_PREEMPT requires KHI_PRODUCERS=1' >&2; exit 1; }
       flags+=(-DKHI_PREEMPT) ;;
    *) echo 'KHI_PREEMPT must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_PRODUCERS:-0} in
    0) ;;
    1) flags+=(-DKHI_PRODUCERS) ;;
    *) echo 'KHI_PRODUCERS must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_DISORDER:-0} in
    0) ;;
    1) [[ ${KHI_CHANNELS:-0} == 1 ]] || { echo 'KHI_DISORDER requires KHI_CHANNELS=1' >&2; exit 1; }
       flags+=(-DKHI_DISORDER) ;;
    *) echo 'KHI_DISORDER must be 0 or 1' >&2; exit 1 ;;
esac
if [[ ${KHI_CHANNELS:-0} == 1 ]]; then flags+=(-DKHI_CHANNELS); fi
sed -n '/^const struct page_table_level_info pmap_table_level_info_4k\[\] =/,/^};/p' \
    osfmk/arm/pmap/pmap.c > "$work/inc/geometry.inc"
stores=("$work/"{vm_map_store,vm_entry_lock}.c)
if [[ "$version" == xnu-12377.1.9 ]]; then
    flags+=(-DKHI_XNU_1_9)
    # No iBoot in KHB1. Use the simulator bound for the unused command line.
    mkdir -p "$work/inc/iBoot"
    # No optional Apple feature macros for this VMAPPLE carrier.
    : > "$work/inc/AppleFeatures.h"
    echo "#define MACH_VM_DEBUG 0" > "$work/inc/mach_vm_debug.h"
    echo "#define IBOOT_MAX_ENV_VAR_DATA_SIZE 1024" > "$work/inc/iBoot/boot_args_abi.h"
    stores=(osfmk/vm/vm_map_store{,_ll,_rb}.c)
fi
python3 "$root/tools/xnu/vm.py" "$work"
python3 "$root/tools/xnu/pcb.py" "$work/pcb.c"
clang "${flags[@]/-std=gnu17/-std=gnu++20}" -fno-rtti -fno-exceptions -c libkern/c++/priority_queue.cpp -o "$work/priority_queue.bc"
# These interfaces are outside the reachable startup phases. Keep only
# their declarations so use would require a real linked implementation.
sed -e 's|^#include <sys/trust_caches.h>|void trust_cache_runtime_init(void); void load_static_trust_cache(void);|' \
    -e 's|^#include <libkern/version.h>|extern const char version[]; extern const int version_major, version_minor;|' \
    osfmk/kern/startup.c > "$work/startup.c"
python3 -B "$root/tools/xnu/bootstrap.py" "$work"
python3 "$root/tools/xnu/processor.py" "$work/processor.c"
modules=("$work/priority_queue.bc")
files=(
    "$root/runtime/xnu/"{machine,wait,clock_arm,vm,ipc,restartable}.c
    osfmk/kern/{host,exception}.c
    "$work/"{khi_task_ref,khi_ledger,khi_startup,khi_task,khi_thread_act,khi_compact_id,khi_ipc_space,khi_ipc_init,khi_ipc_entry,khi_ipc_tt,khi_ipc_policy}.c
    osfmk/kern/ipc_kobject.c osfmk/ipc/{ipc_port,ipc_mqueue,ipc_object,ipc_voucher}.c
    "${stores[@]}"
    osfmk/vm/{vm_init,vm_resident,vm_map,vm_object,vm_fault}.c
    "$work/"{pcb,processor}.c
    osfmk/kern/timer_call.c osfmk/arm/{cpu_common,arm_timer}.c
    bsd/kern/qsort.c "$work/khi_status.c" osfmk/arm64/{machine_task,sme}.c
    "$work/khi_clock_oldops.c" osfmk/kern/{clock,ipc_clock,lock_mtx,lock_group,lock_rw,turnstile,sched_rt,sched_common,thread_group}.c
    osfmk/kern/{task_policy,thread_policy}.c "$work/khi_sched_prim.c"
    osfmk/kern/{sched_dualq,bsd_kern,timer}.c "$work/khi_priority.c"
    libkern/os/refcnt.c libkern/gen/OSAtomicOperations.c
)
diagnostic=("${modules[@]}")
inventory_files=("$work/startup.c" osfmk/arm64/status.c osfmk/kern/{clock_oldops,priority,sched_prim,task_ref,task,thread_act,compact_id,ipc_tt}.c
    osfmk/ipc/{ipc_init,ipc_space,ipc_entry,ipc_policy}.c)
for file in "${files[@]}" "${inventory_files[@]}"; do
    object="$work/$(basename "$file" .c).bc"
    private=()
    if [[ "$file" == osfmk/vm/vm_resident.c ]]; then private=(-Dvm_page_bootstrap=platform_vm_page_bootstrap); fi
    if [[ "$file" == osfmk/vm/vm_map.c ]]; then private=(-DVM_UNSAFE_TYPES=1 -Wno-implicit-enum-enum-cast); fi
    if [[ "$file" == "$work/vm_entry_lock.c" ]]; then private=(-Wno-gnu-folding-constant); fi
    if [[ "$file" == osfmk/kern/exception.c ]]; then
        private=(-include "$work/exc_client.h" -include "$work/mach_exc_client.h")
    fi
    if [[ "$file" == osfmk/kern/task_policy.c ]]; then private=(-include "$work/task_client.h"); fi
    if [[ "$file" == osfmk/kern/timer_call.c ]]; then private=(-Dtimer_call_cancel=unavailable_platform_timer_cancel); fi
    if [[ "$file" == libkern/os/refcnt.c || "$file" == bsd/kern/qsort.c ]]; then
        private=(-UMACH_KERNEL_PRIVATE -UOSFMK_KERNEL_PRIVATE -DBSD_KERNEL_PRIVATE)
    fi
    if [[ "$file" == "$work/khi_ledger.c" ]]; then private=(-iquote "$root/runtime/xnu"); fi
    clang "${flags[@]}" "${private[@]}" -c "$file" -o "$object"
    case "$file" in
      "$root/runtime/xnu/machine.c")
        modules+=("$object")
        clang "${flags[@]}" -DKHI_BOOTSTRAP_INVENTORY -c "$file" -o "$work/inventory_machine.bc"
        diagnostic+=("$work/inventory_machine.bc");;
      "$work/khi_"*) modules+=("$object");;
      "$work/startup.c"|osfmk/arm64/status.c|osfmk/kern/clock_oldops.c|osfmk/kern/priority.c|osfmk/kern/sched_prim.c|osfmk/kern/task_ref.c|osfmk/kern/task.c|osfmk/kern/thread_act.c|osfmk/kern/compact_id.c|osfmk/kern/ipc_tt.c|\
      osfmk/ipc/ipc_init.c|osfmk/ipc/ipc_space.c|osfmk/ipc/ipc_entry.c|osfmk/ipc/ipc_policy.c)
        diagnostic+=("$object");;
      *) diagnostic+=("$object"); modules+=("$object");;
    esac
done
# Preserve the selected boot registrations and the two carrier entries.
# Reject missing subsystems before inlining changes local symbol names.
cd "$work"
# Both conversions may be inlined into the ARM64 flavor dispatchers by
# Clang before llvm-link. Check the adapted status unit and the reachable
# dispatchers separately.
llvm-nm --defined-only --just-symbol-name khi_status.bc > status.defs
for name in saved_state_to_thread_state64 thread_state64_to_saved_state; do
    grep -Fxq "_$name" status.defs || { echo "missing XNU conversion $name" >&2; exit 1; }
done
llvm-link "${modules[@]}" -S -o kernel.ll
python3 "$root/tools/xnu/startup.py" kernel.ll selected.ll
# Diagnostic only. Inventory references when retaining the whole upstream
# kernel entry instead of the carrier. Do not link this module into KHP1.
llvm-link "${diagnostic[@]}" -S -o original.ll
python3 "$root/tools/xnu/startup.py" original.ll inventory.ll
opt -passes='internalize,globaldce' -internalize-public-api-list=kernel_bootstrap \
    inventory.ll -o bootstrap.bc
llvm-nm --undefined-only --just-symbol-name bootstrap.bc | LC_ALL=C sort -u > "$out/mach.bootstrap-externs"
opt -passes='internalize,globaldce' -internalize-public-api-list=glenda_xnu_step,glenda_xnu_boot,glenda_xnu_user_fault \
    selected.ll -S -o reachable.ll
if [[ "$version" == xnu-12377.1.9 ]]; then
    specific=(ledger_template_create ledger_template_complete ledger_entry_add
        vm_map_store_lookup_entry_rb _vm_map_store_entry_link _vm_map_store_entry_unlink
        vm_map_store_entry_link_ll vm_map_store_entry_unlink_ll vm_map_store_entry_link_rb
        vm_map_store_entry_unlink_rb processor_state_update_from_thread thread_suspend thread_resume)
else
    specific=(ledger_template_finalize vm_map_store_insert vm_map_store_remove vm_map_store_destroy
        processor_state_update_from_new_thread thread_suspend_internal thread_resume_internal)
fi
for name in "${specific[@]}" carrier_bootstrap_services thread_bind clock_service_create ipc_clock_init clock_get_time clock_get_system_nanotime \
        kernel_thread_create carrier_load_context carrier_kernel_continue restartable_init carrier_restartable_ready host_statistics_init exception_init \
        waitq_assert_wait64_locked waitq_pull_thread_locked task_deallocate_grp task_deallocate_internal machine_task_terminate thread_start clear_wait thread_go thread_setrun \
        sched_dualq_initial_thread_sched_mode sched_compute_timeshare_priority sched_set_thread_base_priority thread_recompute_sched_pri set_sched_pri \
        mach_init_activity_id mach_generate_activity_id thread_zone_startup carrier_thread_zone_wire task_reference_grp \
        thread_init ledger_key_lookup ledger_instantiate ledger_reference ledger_dereference \
        machine_thread_get_state machine_thread_set_state \
        carrier_private_right mach_port_type mach_port_get_refs mach_port_mod_refs ipc_right_delta \
        ipc_task_init ipc_thread_init ipc_kobject_alloc_port ipc_port_alloc_special \
        ipc_mqueue_init ipc_kobject_register_startup kernel_bootstrap ipc_init ipc_space_create ipc_space_terminate ipc_entry_claim \
        thread_create_internal compact_id_get compact_id_put ipc_entry_lookup ipc_entry_dealloc task_init task_create_internal machine_thread_init clock_init \
        vm_mem_bootstrap vm_page_init zone_get_early_alloc_size vm_object_bootstrap vm_map_init \
        vm_fault_init vm_map_store_init vm_map_store_lookup_entry \
        kernel_startup_bootstrap kernel_startup_initialize_upto sched_init clock_timebase_init \
        processor_bootstrap timer_call_init \
        task_terminate_internal thread_terminate_internal thread_terminate_queue_invoke \
        thread_hold thread_release thread_unblock thread_mark_wait_locked sched_dualq_processor_enqueue \
        sched_dualq_processor_csw_check mach_timebase_info_trap task_ref_count_init \
        machine_thread_create machine_thread_inherit_taskwide machine_thread_destroy machine_thread_state_initialize machine_thread_set_tsd_base; do
    grep -Eq "^define .* @$name\(" reachable.ll || { echo "missing XNU call $name" >&2; exit 1; }
done
sed -n -E 's/^define .* @([A-Za-z0-9_]+)\(.*/\1/p' reachable.ll | LC_ALL=C sort > "$out/mach.reachable"
opt -passes='default<O2>,globaldce' reachable.ll -S -o linked.ll
python3 - <<'PYTHON'
import re
for line in open("linked.ll"):
    if re.search(r"UNSUPPORTED_XNU_ALLOCATOR|@(kalloc|zalloc(?!_id\()|kfree|zfree(?!_id\()|trust_cache|fki_)", line):
        raise ValueError("unsupported dependency in Mach activation: " + line[:120])
PYTHON
# Preserve Clang's ARM64 structure layouts. Use the baseline AArch64
# instruction set and ELF sections instead of the Apple CPU profile.
sed -E 's/,? section "[^"]+"//g;s/"target-(cpu|features)"="[^"]*"//g;s/"tune-cpu"="[^"]*"//g' linked.ll > machine.ll
elf=(--target=aarch64-none-elf -march=armv8-a -mgeneral-regs-only -ffixed-x18 -mno-outline-atomics -fpie -ffreestanding -O2)
clang "${elf[@]}" -Wno-override-module -c machine.ll -o machine.o
if [[ "$version" == xnu-12377.1.9 ]]; then elf+=(-DKHI_XNU_1_9); fi
clang "${elf[@]}" -c "$root/runtime/xnu/freestanding.c" -o freestanding.o
llvm-nm --defined-only machine.o > "$out/mach.symbols"
for symbol in glenda_xnu_boot glenda_xnu_step glenda_xnu_user_fault admit_state check_rejections carrier_switch_context carrier_call_continuation; do
    grep -Eq " $symbol$" "$out/mach.symbols"
done
KHI_MACH=1 bash "$root/tests/virtualization/khi/build.sh" "$out" "$work/machine.o" "$work/freestanding.o"
python3 "$root/tools/xnu/audit.py" "$out/xnu.elf" "$out/hosted.elf"
printf '%s\n' "$version $revision" > "$out/mach.version"
