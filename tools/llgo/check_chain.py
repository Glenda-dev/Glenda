"""Closed-world admission for the four audited scalar Step functions only."""
import hashlib
from pathlib import Path
import re
import sys

# LLGo NewGen 36993b18. The hashes are identical across the three targets.
# A/C each call apply once, B at most twice with a checked first result,
# D only adds four. Each first invokes the context check with method zero.
# Re-review any compiler change. Never regenerate this list during builds.
BODIES = (
    "fd5c868d10f491c825c22eb40bbae59b76bc6b0feec54d3e2cd3355b00fe67b8",
    "f983f0a33dc1009f7275983b5fdbf3194294e27b4b749e1fcbb15f2eadf51ae8",
    "3dbd097677129ef4ca260239268fa11831c7b4853e82012de7e86a143bda4c69",
    "b9c760f95fbf14974d74bf1504f431144857ac59b8fb664eb91ebfc27c0baf68",
)


def checked(text, role):
    bodies = re.findall(r"^define i64 @glenda_handle\(i64 %p0\) #1 \{\n.*?^\}\n",
                        text, re.M | re.S)
    if len(bodies) != 1 or hashlib.sha256(bodies[0].encode()).hexdigest() != BODIES[role]:
        raise ValueError("unapproved Go call graph")
    # Compile only the reviewed entry and the checked scalar import. No LLGo
    # metadata, module initializer, alias or other runtime symbol is linked.
    return bodies[0].replace(" #1 {", " {") + "declare i64 @glenda_chain_call(i64, i64)\n"


def stack(text):
    sizes = re.findall(r"^\s*([0-9]+)\s+(\S+)\s*$", text, re.M)
    if (sorted(name for _, name in sizes) != ["glenda_chain_call", "glenda_entry", "glenda_handle"]
            or sum(int(n) for n, _ in sizes) > 256):
        raise ValueError("missing or excessive local stack sizes")


if __name__ == "__main__":
    directory, role, mode = Path(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
    if mode == "ir":
        ir = (directory / "entry.ll").read_text()
        body = checked(ir, role)
        for injected in ("call void @runtime.alloc()", "call void @runtime.morestack()",
                         "call void %unknown()", "br label %entry"):
            try:
                checked(ir.replace("entry:\n", f"entry:\n  {injected}\n"), role)
            except ValueError:
                continue
            raise ValueError("unsafe mutation admitted")
        (directory / "checked.ll").write_text(body)
    elif mode == "stack":
        stack((directory / "stack.txt").read_text())
    else:
        raise ValueError("unknown audit mode")
