"""Check the actual NewGen Receive probe and retain its emitted root bitmap."""
import argparse
from pathlib import Path
import re
import struct
import subprocess

NAME = "glenda/tools/llgo/testdata.Receive"
IMPORTS = {
    "tlsPtr": ("ptr", ""),
    "chanrecvGo": ("i1", "ptr, ptr, i1"),
    "checkNil": ("void", "ptr"),
    "gcRegisterRootTable": ("void", "ptr"),
    "gcPush2": ("void", "ptr, ptr"),
    "gcPush3": ("void", "ptr, ptr"),
    "gcPop": ("void", "ptr, ptr"),
    "coroAllocFrame": ("ptr", "i64"),
    "coroFreeFrame": ("void", "ptr"),
    "coroSuspend": ("void", "i32, ptr"),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check(ir):
    bitmap, = re.findall(
        r'^@"(rtti\.type\.glenda_tools_llgo_testdata\.Receive_frame\.[a-f0-9]+\$gcdata)"'
        r' = linkonce_odr hidden constant \[1 x i8\] c"\\09", align 1$', ir, re.M)
    descriptor, = [line for line in ir.splitlines() if line.startswith('@"' + bitmap[:-7] + '" = ')]
    size = (r' \00\00\00\00\00\00\00' * 2)
    require(f'[24 x i8] c"{size}' in descriptor and f'ptr @"{bitmap}"' in descriptor,
            "unexpected Receive frame size, pointer prefix or root map")
    first, = re.findall(r'define hidden i64 @"' + re.escape(NAME) +
                        r'"\(ptr captures\(none\) readonly %p0\) [^\n]*\{\n(.*?)\n}', ir, re.S)
    resume, = re.findall(r'define internal i32 @"' + re.escape(NAME) +
                         r'\$resume"\(ptr %p0, ptr %p1, ptr %p2\) [^\n]*\{\n(.*?)\n}', ir, re.S)
    require(re.search(r'invoke i32 \(ptr, ptr, ptr\) %\w+\(ptr %p0, ptr %\w+, ptr %\w+\)', resume)
            and 'ret i32 1' in resume and 'ret i32 0' in resume, "unknown resume convention")
    for name, (ret, args) in IMPORTS.items():
        require(ir.splitlines().count(f'declare {ret} @"runtime.{name}"({args})') == 1,
                f"wrong runtime.{name} signature")
    helpers = set(re.findall(r'@"runtime\.([^"]+)"\(', first + resume))
    require(helpers == IMPORTS.keys() - {"gcRegisterRootTable"}, "unexpected receive helper")
    alloc, = re.finditer(r'(%\w+) = call ptr @"runtime.coroAllocFrame"\(i64 32\)', first)
    stores, after = first[alloc.end():].split('call void @"runtime.coroSuspend"')
    require(after.startswith(f"(i32 1, ptr {alloc[1]})"), "unexpected suspension state or frame")
    slots = re.findall(
        rf'(%\w+) = getelementptr i8, ptr {alloc[1]}, i64 (\d+)\s+'
        r'store (\w+) ([^,]+), ptr \1, align (\d+)', stores)
    address, = re.findall(r'(%\w+) = ptrtoint ptr @"' + re.escape(NAME) + r'\$resume" to i64', stores)
    require(len(slots) == 5 and slots[0][3].startswith("%") and [s[1:] for s in slots] == [
        ("0", "ptr", slots[0][3], "8"), ("8", "i64", address, "8"),
        ("16", "i32", "1", "4"), ("20", "i32", "1", "4"), ("24", "ptr", "%p0", "8"),
    ], "unexpected child, resume, state, flags or parameter slot")
    return bitmap


def linked(path, machine):
    header = path.read_bytes()[:20]
    require(header[:6] == b"\x7fELF\x02\x01" and struct.unpack_from("<H", header, 18)[0] == machine,
            "wrong linked architecture")
    symbols = subprocess.check_output(["llvm-nm", "--format=just-symbols", path], text=True).splitlines()
    for name in [NAME, NAME + "$resume", "glenda_receive_bitmap", *("runtime." + s for s in IMPORTS)]:
        require(symbols.count(name) == 1, "missing or ambiguous linked symbol " + name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ir", type=Path)
    parser.add_argument("--arch", choices=("x86_64", "aarch64", "riscv64", "loongarch64"))
    parser.add_argument("--retain", type=Path)
    parser.add_argument("--object", type=Path)
    parser.add_argument("--linked", type=Path)
    args = parser.parse_args()
    ir = args.ir.read_text()
    bitmap = check(ir)
    if args.arch:
        require(f'target triple = "{args.arch}-unknown-none-elf"' in ir.splitlines(), "wrong target")
    if args.retain:
        # Prevent LLVM from dropping unreferenced RTTI without altering instructions.
        args.retain.write_text(ir + f'\n@glenda_receive_bitmap = hidden constant ptr @"{bitmap}"\n')
    if args.object:
        imports = subprocess.check_output(
            ["llvm-nm", "--undefined-only", "--format=just-symbols", args.object], text=True)
        require(set(imports.splitlines()) == {"runtime." + s for s in IMPORTS}
                | {"_Unwind_Resume", "__llgo_eh_personality"}, "unexpected native helper set")
    if args.linked:
        linked(args.linked, {"x86_64": 62, "aarch64": 183, "riscv64": 243, "loongarch64": 258}[args.arch])


if __name__ == "__main__":
    try:
        main()
    except ValueError as exc:
        raise SystemExit(f"LLGo Receive ABI rejected: {exc}") from None
