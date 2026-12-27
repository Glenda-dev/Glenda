"""Bind Mach integration evidence to the linked, unstripped ARM64 image."""
import hashlib
from pathlib import Path
import re
import subprocess
import tempfile

SYMBOLS = (
    "glenda_xnu_boot", "glenda_xnu_step", "glenda_xnu_user_fault",
    "carrier_switch_context", "carrier_call_continuation", "kernel_bootstrap",
    "task_create_internal", "thread_terminate_internal", "mach_port_get_refs",
    "machine_thread_destroy",
)


def linked_xnu(elf, flat, base, rx_bytes, *, legacy=False):
    # On 1.9 the compiler inlines the two store links. Require the retained
    # RB lookup, old thread-control call and dynamic ledger lookup instead.
    symbols = SYMBOLS + (("vm_map_store_lookup_entry", "thread_resume", "ledger_key_lookup")
                         if legacy else ("vm_map_store_insert",))
    with tempfile.TemporaryDirectory() as tmp:
        image = Path(tmp) / "linked.elf"
        image.write_bytes(elf)
        code = image.with_suffix(".bin")
        subprocess.run(["llvm-objcopy", "-O", "binary", image, code], check=True)
        if code.read_bytes() != flat:
            raise ValueError("Mach ELF differs from the KHP1 payload")
        nm = subprocess.check_output(["llvm-nm", "--defined-only", image], text=True)
    text = {}
    for line in nm.splitlines():
        m = re.fullmatch(r"([0-9a-fA-F]+) [tT] (\S+)", line)
        if legacy and m and m[2] == "vm_map_store_insert":
            raise ValueError("unexpected B+ tree for the 1.9 map profile")
        if not m or m[2] not in symbols:
            continue
        offset = int(m[1], 16) - base
        if m[2] in text or offset % 4 or not 0 <= offset <= rx_bytes - 4:
            raise ValueError("invalid Mach text symbol " + m[2])
        text[m[2]] = offset
    if len(set(text.values())) != len(symbols):
        raise ValueError("missing or aliased Mach entry points")
    return {"elf_sha256": hashlib.sha256(elf).hexdigest(), "text_offsets": text}
