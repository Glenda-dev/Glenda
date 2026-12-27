"""Apply the isolated carrier's machine adaptations to a temporary PCB unit."""
from pathlib import Path
import sys
import os
legacy = os.environ.get("KHI_XNU") == "xnu-12377.1.9"
src = Path("osfmk/arm64/pcb.c").read_text()

def replace(before, after):
    global src
    if src.count(before) != 1:
        raise ValueError(f"unexpected XNU PCB source for {before!r}")
    src = src.replace(before, after)

# The only save-state allocator the two internal continuations use.
replace("ZONE_DEFINE_TYPE(user_ss_zone, \"user save state\", arm_context_t, ZC_NONE);",
        "extern arm_context_t *carrier_state(thread_t);")
replace("zalloc_flags(user_ss_zone,\n\t\t    Z_WAITOK | Z_NOFAIL)", "carrier_state(thread)")
replace("zfree(user_ss_zone, thread_user_ss);",
        "if (thread_user_ss != carrier_state(thread)) __builtin_trap();\n"
        "\t\tbzero(thread_user_ss, sizeof(*thread_user_ss));")
if legacy:
    replace("zfree(sme_ss_zone, sme_ss);", "__builtin_trap();")
else:
    replace("zfree(matrix_ss_zone, thread->machine.umatrix_hdr);","__builtin_trap();")
# No hardware debug context or direct changes to physical thread registers.
start = src.index("\tif (thread->machine.DebugData != NULL)", src.index("\nmachine_thread_destroy("))
end = src.index("\n}" if legacy else "\n#if CONFIG_SPTM", start)
src = src[:start] + "\tif (thread->machine.DebugData) __builtin_trap();\n" + src[end:]
replace("\t\tmp_disable_preemption();\n\t\tset_tpidrro(tsd_base);\n\t\tmp_enable_preemption();",
        "\t\t/* Current TLS is also resolved via the active thread. */")
Path(sys.argv[1]).write_text(src)
