"""Check staged Glenda Nginx continuation ABI before FatELF packing.

The profile is build input. Both nodes must still validate the executed
images, actual CPU state, live TLS, stack bounds and stop witness.
"""
import argparse
import hashlib
import json
import struct
import subprocess
import re
from pathlib import Path

# CPU layout matches application/context.rs. Opcode sequence ends exactly at
# the C return instruction. No instruction scanning or guessed symbol offsets.
TARGETS = {
    "x86_64": ([62, 1, 832, 1, 0xcd5, 7, 576, 256], "0f05", "c3", "fs.base", "[rsp]"),
    "aarch64": ([183, 2, 520, 4, 0xf0000000, 1, 0, 0], "010000d4", "c0035fd6", "tpidr_el0", "x30"),
    "riscv64": ([243, 3, 264, 2, 0, 1, 0, 0], "73000000", "67800000", "x4", "x1"),
    "loongarch64": ([258, 4, 272, 4, 0, 1, 0, 0], "00002b00", "2000004c", "r2", "r1"),
}


def require(cond, why):
    if not cond:
        raise ValueError(why)


def image(data, target, interpreter):
    profile, invoke, ret, tp, ra = TARGETS[target]
    require(data[:7] == b"\x7fELF\x02\x01\x01", "expected ELF64 LE")
    kind, machine, _, entry, ph, sh, _, _, psz, np, ssz, ns, _ = struct.unpack_from("<HHIQQQIHHHHHH", data, 16)
    require((kind, machine, psz, ssz) == (3, profile[0], 56, 64), "target mismatch")
    meta = dict(sha256=hashlib.sha256(data).hexdigest(), entry=entry, tls=None)
    text = []
    for index in range(np):
        ty, flags, off, va, _, size, mem, align = struct.unpack_from("<IIQQQQQQ", data, ph+psz*index)
        require(off+size <= len(data), "segment out of file")
        if ty == 1 and flags == 5:
            text.append((va, off, size))
        if ty == 3:
            require(data[off:off+size] == b"/lib/ld-glenda.so.1\0", "unexpected interpreter")
            meta["interpreter"] = "/lib/ld-glenda.so.1"
        if ty == 7:
            require(meta["tls"] is None and size <= mem and align > 0 and align & (align-1) == 0, "PT_TLS mismatch")
            meta["tls"] = dict(va=va, prefix=size, total=mem, alignment=align)
    require(any(va <= entry < va+size for va, _, size in text), "non-executable entry")
    if not interpreter:
        require("interpreter" in meta, "missing interpreter")
        return meta
    sections = [struct.unpack_from("<IIQQQQIIQQ", data, sh+ssz*i) for i in range(ns)]
    points = {}
    for _, ty, _, _, off, size, link, _, _, step in sections:
        if ty != 11:
            continue
        require(step == 24 and size % step == 0 and off+size <= len(data), "bad dynsym")
        start, length = sections[link][4:6]
        names = data[start:start+length]
        for pos in range(off, off+size, step):
            name, info, other, section, pc, n = struct.unpack_from("<IBBHQQ", data, pos)
            sym = names[name:names.index(0, name)]
            if sym not in (b"__glenda_resume", b"__glenda_signal_start", b"__glenda_thread_start"):
                continue
            require(sym not in points and (info, other) == (18, 0) and 0 < section < ns, "invalid exported entry")
            require(pc % profile[3] == 0 and any(v <= pc < v+s for v, _, s in text), "invalid instruction address")
            points[sym] = pc
            if sym == b"__glenda_resume":
                before, after = bytes.fromhex(invoke), bytes.fromhex(ret)
                require(n == len(after), "unexpected continuation size")
                loc, = (o+pc-v for v, o, s in text if v+len(before) <= pc <= v+s-n)
                require(data[loc-len(before):loc+n] == before+after, "wrong Invoke or return")
    require(len(points) == 3, "missing dynamic continuation")
    meta.update(cpu=profile, tp=tp, caller=ra, symbols={k.decode(): v for k, v in points.items()})
    return meta


def check_scalar(path):
    listing = subprocess.check_output(
        ["llvm-objdump", "-d", "--mattr=+lsx,+lasx", "--no-show-raw-insn", str(path)],
        text=True)
    instructions = re.findall(r"^\s*[a-f0-9]+:\s+(\S+)", listing, re.M)
    require(instructions, f"no disassembly for {path}")
    for mnemonic in instructions:
        require(not mnemonic.startswith(("v", "xv")), f"{path} uses LSX/LASX: {mnemonic}")
    return len(instructions)


def check(root):
    result = {}
    for isa in TARGETS:
        base = root / isa
        exe = base / "usr/sbin/nginx"
        if not exe.exists():
            exe = base / "init"
        result[isa] = dict(nginx=image(exe.read_bytes(), isa, False),
                           loader=image((base/"lib/ld-glenda.so.1").read_bytes(), isa, True))
        if isa == "loongarch64":
            result[isa]["scalar_instructions"] = {
                str(path.relative_to(base)): check_scalar(path)
                for path in (exe, *sorted((base/"lib").glob("*"))) if path.is_file()
            }
    return dict(targets=result, binding=dict(bytes=64, stable_va=True, gmvoff=64, masks=[4, 12]),
                stack=dict(initial=[0x3600000, 0x3800000], child="ThreadInfo.stack and stackBytes"),
                tls_reservation=[0x3800000, 0x3840000])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", type=Path)
    print(json.dumps(check(parser.parse_args().stage), sort_keys=True, indent=2))
