"""Closed-world review of one scalar, leaf-only LLGo scheduling policy."""
from hashlib import sha256
from pathlib import Path
import re
import struct
import subprocess
import sys

# Reviewed with NewGen 36993b18d86e4b77221249972831fdeec2773038, LLVM 23.1.7.
# Forward branches, integer registers and returns only. No loads, stores,
# TLS, helper calls or stack allocation. Never learn digests from build output.
BODY = "a20ed6e3d64ac768820146fed0fdecc9834ca58af5c976e100c2431190d4631d"
PAGES = {
    "aarch64": (183, 116, "280ba9fe9c7c0549d58eee34e0e2b8fbe05c6b6ec40d719f6864624eb3bf733c"),
    "riscv64": (243, 136, "758a0915456b7cc940a168913cb98d43fb5b1dbb51041c4604b1b167ead9194c"),
    "x86_64": (62, 130, "b143879b63c9b050b0b5ce48df7fc54f906e4e5a621a68ca96c2019b6ebc5abd"),
}


def require(ok, reason):
    if not ok:
        raise ValueError("rescue policy " + reason)


def extract(ir, arch):
    require(f'target triple = "{arch}-unknown-none-elf"' in ir.splitlines(), "triple")
    code, = re.findall(r"^define i64 @glenda_rescue\(i64 %p0, i64 %p1, i64 %p2\) #1 \{\n.*?^\}\n",
                       ir, re.S | re.M)
    require(sha256(code.encode()).hexdigest() == BODY, "unknown Go body")
    # Do not import attributes, declarations, module globals or initializers.
    return code.replace(" #1 {", " align 4096 {")


def page(raw, arch):
    machine, size, approved = PAGES[arch]
    require(raw[:6] == b"\x7fELF\x02\x01" and struct.unpack_from("<H", raw, 18)[0] == machine,
            "architecture")
    offset, = struct.unpack_from("<Q", raw, 32)
    stride, count = struct.unpack_from("<HH", raw, 54)
    require(stride == 56 and count <= 32, "program headers")
    loads = [struct.unpack_from("<IIQQQQQQ", raw, offset + stride*i) for i in range(count)]
    segment, = [s for s in loads if s[:2] == (1, 5)]
    _, _, file, va, _, length, mem, align = segment
    require(va == 8192 and align == 4096 and length == mem == 4096 + size
            and file + length <= len(raw), "code extent")
    code = raw[file+4096:file+length].ljust(4096, b"\0")
    require(sha256(code).hexdigest() == approved, "unreviewed final code")


def linked(directory, arch):
    path = directory / "module.elf"
    page(path.read_bytes(), arch)
    def output(*args):
        return subprocess.check_output([*args, path], text=True)
    symbols = [line.split() for line in output("llvm-nm", "-S").splitlines()
               if line.endswith(" glenda_rescue")]
    require(symbols == [["0000000000003000", f"{PAGES[arch][1]:016x}", "t", "glenda_rescue"]],
            "symbol")
    require(re.findall(r"^\s*([0-9]+)\s+(\S+)\s*$", output("llvm-readelf", "--stack-sizes"), re.M)
            == [("0", "glenda_rescue")], "stack")
    for address in re.findall(r"^([0-9a-f]{16})\s+", output("llvm-readelf", "-r"), re.M):
        require(not 0x3000 - 7 <= int(address, 16) < 0x4000, "code relocation")


if __name__ == "__main__":
    directory, arch, mode = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
    ir = (directory / "policy.ll").read_text()
    code = extract(ir, arch)
    if mode == "ir":
        (directory / "rescue.ll").write_text(code)
    elif mode == "linked":
        require(code == (directory / "rescue.ll").read_text(), "compiler input")
        linked(directory, arch)
    else:
        raise ValueError("unknown audit step")
