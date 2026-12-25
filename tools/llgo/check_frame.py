"""Check the compiler's actual layout for testdata.Receive on each target."""

import re
import sys
from pathlib import Path

ir = Path(sys.argv[1]).read_text()
if not re.search(r'Receive_frame\.[a-f0-9]+\$gcdata".*?c"\\09"', ir):
    sys.exit("missing child and live-parameter pointer map")
alloc = re.search(r'(%\w+) = call ptr @"runtime.coroAllocFrame"\(i64 32\)', ir)
if not alloc:
    sys.exit("missing 32-byte cframe")
body = ir[alloc.end():].split('call void @"runtime.coroSuspend"', 1)
if len(body) != 2 or not body[1].startswith(f"(i32 1, ptr {alloc[1]})"):
    sys.exit("unexpected suspension state or frame")
slots = re.findall(
    rf'(%\w+) = getelementptr i8, ptr {alloc[1]}, i64 (\d+)\s+'
    r'store (\w+) ([^,]+), ptr \1, align (\d+)', body[0]
)
resume = re.search(r'(%\w+) = ptrtoint ptr @"[^"]+\.Receive\$resume" to i64', body[0])
if not resume or len(slots) != 5 or [s[1:] for s in slots] != [
    ("0", "ptr", slots[0][3], "8"),
    ("8", "i64", resume[1], "8"),
    ("16", "i32", "1", "4"),
    ("20", "i32", "1", "4"),
    ("24", "ptr", "%p0", "8"),
] or not slots[0][3].startswith("%"):
    sys.exit("unexpected child, resume, state, flags or parameter slot")
