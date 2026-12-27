"""Materialize selected XNU STARTUP entries in writable ELF storage.

Mach-O's section-start/end pseudo-symbols aren't defined by the ELF linker.
Use Clang's actual descriptors, including their subsystem and rank, for the
single CPU bootstrap. The upstream kernel sorts and invokes these entries.
"""
from pathlib import Path
import os
import re
import sys

ir = Path(sys.argv[1]).read_text()
required = ("startup_debug", "serverperfmode", "thread_zone_startup", "sched_init", "carrier_cpu_init",
            "carrier_time_init", "ipc_init", "carrier_kobject_types", "ipc_policy_set_defaults", "vm_map_steal_memory")
if os.environ.get("KHI_XNU") == "xnu-12377.1.9":
    required = tuple(n for n in required if n not in ("sched_init", "carrier_cpu_init", "carrier_time_init"))
records = []
for name in required:
    found = re.findall(
        rf"^@__startup_\w+_entry_{name}_\d+ = internal constant "
        r"(%struct\.startup_entry \{[^\n]+?\}), section ", ir, re.MULTILINE)
    if len(found) != 1:
        raise ValueError(f"missing or ambiguous STARTUP entry for {name}")
    records.append(found[0])
# Select the original clock kobject registration by its argument.
clock = re.findall(
    r"^@__startup_MACH_IPC_entry_ipc_kobject_register_startup_\d+ = internal constant "
    r"(%struct\.startup_entry \{[^\n]+?ptr @ipc_kobject_ops_IKOT_CLOCK \}), section ",
    ir, re.MULTILINE)
if len(clock) != 1:
    raise ValueError("missing or ambiguous clock registration")
records.append(clock[0])
layout = f"[{len(records)} x %struct.startup_entry]"
symbol = "@carrier_startup"
for edge, target in (
    ("start", symbol),
    ("end", f"getelementptr ({layout}, ptr {symbol}, i64 1)"),
):
    key = f'@"\\01section${edge}$__BOOTDATA$__init_entry_set"'
    line = next(line for line in ir.splitlines() if line.startswith(key+" = external"))
    ir = ir.replace(line, "").replace(key, target)
ir = re.sub(r"^@llvm\.(compiler\.)?used = .*", "", ir, flags=re.MULTILINE)
ir = ir.replace("@startup_entry_cur = ", f"{symbol} = internal global {layout} [{', '.join(records)}], align 8\n@startup_entry_cur = ",1)
Path(sys.argv[2]).write_text(ir)
