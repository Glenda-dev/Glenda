"""Mutation tests over the real per-target NewGen output, before code generation."""
from pathlib import Path
import re
import sys

from check_frame import check


def mutations(ir):
    cases = {
        "frame size": ('@"runtime.coroAllocFrame"(i64 32)', '@"runtime.coroAllocFrame"(i64 40)'),
        "root map": (r'c"\09", align 1', r'c"\01", align 1'),
        "resume ABI": ('define internal i32 @"glenda/tools/llgo/testdata.Receive$resume"',
                       'define internal fastcc i32 @"glenda/tools/llgo/testdata.Receive$resume"'),
        "helper signature": ('declare void @"runtime.coroSuspend"(i32, ptr)',
                             'declare void @"runtime.coroSuspend"(i64, ptr)'),
        "implicit helper": ('call void @"runtime.gcPush2"(',
                            'call void @"runtime.growslice"()\n  call void @"runtime.gcPush2"('),
    }
    alloc, = re.findall(r'(%\w+) = call ptr @"runtime.coroAllocFrame"', ir)
    slot = f'getelementptr i8, ptr {alloc}, i64 24'
    cases["parameter offset"] = (slot, slot[:-2] + "16")
    for name, (old, new) in cases.items():
        if ir.count(old) != 1:
            raise RuntimeError(f"ambiguous mutation site for {name}")
        changed = ir.replace(old, new)
        if name == "implicit helper":
            changed += '\ndeclare void @"runtime.growslice"()\n'
        yield name, changed


if __name__ == "__main__":
    original = Path(sys.argv[1]).read_text()
    check(original)
    for name, changed in mutations(original):
        try:
            check(changed)
        except ValueError:
            continue
        raise SystemExit(f"accepted change to {name}")
    print("Receive frame, roots, resume and runtime helper mutations rejected")
