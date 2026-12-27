"""Select the VMAPPLE scalar tree and a bounded KHP resident-page profile."""
from pathlib import Path
import os
import sys

work = Path(sys.argv[1])
def replace(src, old, new):
    if src.count(old) != 1:
        raise ValueError(f"upstream VM source drifted around {old}")
    return src.replace(old, new)

legacy = os.environ.get("KHI_XNU") == "xnu-12377.1.9"
if not legacy:
    store = Path("osfmk/vm/vm_map_store.c").read_text()
    store = replace(store, "#if __arm64__\n#include <arm_neon.h>", "#if 0\n#include <arm_neon.h>")
    # No heap fallback: reject trees deeper than the inline path, and never
    # allow the tree to release a map entry allocated by its owner.
    store = replace(store, """path->vmsp_stack = kalloc_type(struct vms_slot,
		    root.vmsr_depth, Z_WAITOK_ZERO_NOFAIL);""", "__builtin_trap();")
    store = replace(store, """kfree_type(struct vms_slot, path->vmsp_depth,
		    path->vmsp_stack);""", "__builtin_trap();")
    store = replace(store, "vm_map_entry_free_locked(map, entry);", "__builtin_trap();")
    (work/"vm_map_store.c").write_text(store)
    lock = Path("osfmk/vm/vm_entry_lock.c").read_text()
    lock = replace(lock, "\t__vm_entry_wakeup_all_waiters(entry, state);\n}\n\n\n#pragma mark init / destroy",
                   """	if (state.vmel_data & VMEL_WAITERS_MASK.vmel_data) __builtin_trap();
}


#pragma mark init / destroy""")
    (work/"vm_entry_lock.c").write_text(lock)
# Reuse the upstream granule accounting and type-size rules. The dynamic
# distributor, per-CPU caches and memory pressure daemon are not installed.
zone = Path("osfmk/kern/zalloc.c").read_text()
granules = zone[zone.index("#if ZSECURITY_CONFIG(ZONE_TAGGING)\n#define ZONE_MIN_ELEM_SIZE"):zone.index("#if ZSECURITY_CONFIG(SAD_FENG_SHUI)\n#define ZONE_CHUNK_ALLOC_SIZE")]
granules += zone[zone.index("static vm_size_t\nzone_elem_adjust_size("):zone.index("\nzone_t\nzone_create_ext(")]
(work/"inc/zone_size.inc").write_text(granules)
# Pack page and map pointers relative to the KHP image on both backends.
overlay = work/"inc/vm"
overlay.mkdir(exist_ok=True)
for header, count in (("vm_page.h",1), ("vm_map_store_internal.h",2)):
    if legacy and header == "vm_map_store_internal.h":
        continue
    raw = Path("osfmk/vm", header).read_text()
    key = "((uintptr_t)VM_MIN_KERNEL_AND_KEXT_ADDRESS)"
    if raw.count(key) != count:
        raise ValueError(header)
    (overlay/header).write_text("extern char __khi_image[];\n" +
                                raw.replace(key, "((uintptr_t)__khi_image)"))
