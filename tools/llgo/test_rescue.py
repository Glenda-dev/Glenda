"""Mutation tests over the real policy IR and the signed-module input."""
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory

from check_rescue import extract, linked


def reject(check, *args):
    try:
        check(*args)
    except ValueError:
        return
    raise AssertionError("unsafe rescue variant accepted")


def run(directory, arch):
    body = (directory / "policy.ll").read_text()
    extract(body, arch)
    anchor = "define i64 @glenda_rescue(i64 %p0, i64 %p1, i64 %p2) #1 {\nentry:\n"
    for mutation in ("call void @runtime.alloc()", "call void @runtime.morestack()",
                     "call ptr @runtime.tlsPtr()", "br label %entry", "call void %other()",
                     "ret i64 %p1"):
        reject(extract, body.replace(anchor, anchor + "  " + mutation + "\n"), arch)
    linked(directory, arch)
    raw = (directory / "module.elf").read_bytes()
    # The reviewed binary has exactly one relocation table. Change an
    # actual r_offset to point one byte inside the isolated code page.
    section, = struct.unpack_from("<Q", raw, 40)
    stride, count, strings = struct.unpack_from("<HHH", raw, 58)
    headers = [struct.unpack_from("<IIQQQQ", raw, section + i*stride) for i in range(count)]
    names = headers[strings][4]
    stack, = [h for h in headers if raw.startswith(b".stack_sizes\0", names + h[0])]
    reloc, = [h for h in headers if h[1] == 4]
    with TemporaryDirectory(dir=directory) as temp:
        target = Path(temp)
        for offset, replacement in ((18, b"\0\0"), (0x2000, bytes([raw[0x2000] ^ 1])),
                                    (stack[4]+8, b"\x10"), (reloc[4], struct.pack("<Q", 0x3001))):
            damaged = bytearray(raw)
            damaged[offset:offset+len(replacement)] = replacement
            (target / "module.elf").write_bytes(damaged)
            reject(linked, target, arch)


if __name__ == "__main__":
    run(Path(sys.argv[1]), sys.argv[2])
    print("Rejected altered rescue IR, machine, code, stack and relocation")
