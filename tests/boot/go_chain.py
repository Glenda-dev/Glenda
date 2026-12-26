"""Run or review the isolated four-module LLGo diagnostic."""
import argparse
import json
import os
import subprocess
from pathlib import Path

from go_runtime import DIAGNOSTIC_ARCHES, SLICE, boot, digest, members
from media import PLATFORMS, TARGET, check, media_arches, read

ROLES = tuple("go-chain-" + suffix for suffix in "abcd")
SCHEMA = "glenda-go-chain-v8"
STACK = "glenda-go-chain-v7"
SHADOW = "glenda-go-chain-v6"
PEAKS = {"aarch64": "80,80,80,80", "riscv64": "64,80,64,64", "x86_64": "96,96,80,96"}
REVIEW = b"review=1 llgo=36993b18d86e4b77221249972831fdeec2773038 llvm=23.1.7\n"
REVOKED = "glenda-go-chain-v5"
RESUMED = "glenda-go-chain-v4"
BOUND = "glenda-go-chain-v3"
CARRIER = "glenda-go-chain-v2"
LEGACY = "glenda-go-chain-v1"


def audit(source, code):
    def run(*args):
        return subprocess.check_output([*args, "audit.elf"], cwd=source,
                                       env=dict(os.environ, LC_ALL="C"))

    check((source / "review.txt").read_bytes() == REVIEW, "different Step review")
    check(len(code) >= 64 and code[40:48] == bytes(8) and code[58:64] == bytes(6)
          and run("llvm-strip", "--strip-sections", "-o", "-") == code, "different stripped Step")
    check(run("llvm-readelf", "--stack-sizes") == (source / "stack.txt").read_bytes(),
          "different compiler stack records")
    check(run("llvm-objdump", "--disassemble", "--no-show-raw-insn") ==
          (source / "disassembly.txt").read_bytes(), "different disassembly")


def inspect(target, schema=SCHEMA, *, release=False):
    profile = "release" if release else "debug"
    image = target / "image/glenda-go-chain-diagnostic" / profile / "universal"
    disk = image / "glenda.img"
    arches = media_arches(image)
    check(set(arches) == DIAGNOSTIC_ARCHES, "incomplete architecture matrix")
    raw = read(disk, "Glenda/boot.index")
    catalog = json.loads(raw)
    check("bindings" not in catalog and len(catalog["modules"]) == 4, "chain catalog")
    kernel = read(disk, "Glenda/kernel.fatelf")
    check(catalog["kernel"] == "kernel.fatelf" and catalog["sha256"] == digest(kernel),
          "kernel identity")
    slices = json.loads((image / "slices.json").read_bytes())
    for arch, code in members(kernel, arches).items():
        path = target / f"bin/glenda-{arch}-uefi-base/{profile}/{arch}/system/kernel.elf"
        check(path.read_bytes() == code and slices[arch]["kernel_sha256"] == digest(code),
              "different base kernel")
        slices[arch]["roles"] = {}
    for i, name in enumerate(ROLES, 2):
        file = f"m{i:07}.fat"
        fat = read(disk, "Glenda/" + file)
        check(catalog["modules"][i-2] == dict(id=i, name=name, mode="kernel", file=file,
                                               sha256=digest(fat)), "wrong chain identity")
        for arch, code in members(fat, arches).items():
            source = target / "go-chain-diagnostic" / arch / name
            check(code == (source / "module.elf").read_bytes(), "changed module")
            files = ("module.elf", "checked.ll", "stack.txt")
            if schema in (STACK, SCHEMA):
                audit(source, code)
                files += ("audit.elf", "review.txt", "disassembly.txt")
            slices[arch]["roles"][name] = {f: digest((source / f).read_bytes()) for f in files}
    evidence = dict(schema=schema, esp_sha256=digest(disk.read_bytes()),
                    index_sha256=digest(raw), slices=slices)
    if release:
        evidence["kernel_profile"] = profile
    return disk, evidence


def events(arch, index, *, schema=SCHEMA):
    legacy = schema == LEGACY
    rival = schema == SCHEMA
    resumed = schema in (RESUMED, REVOKED, SHADOW, STACK, SCHEMA)
    return ["GLENDA:GO_RUNTIME_CHECK", "GLENDA:APPROVED",
            f"GLENDA:CHAIN_ID machine={PLATFORMS[arch][0]} index={index}",
            *("GLENDA:MODULE " + role for role in ROLES),
            *(["GLENDA:NATIVE_SLICE principal=16384 seq=5",
               *(["GLENDA:CHAIN_CONTEND peer=16385 route=B result=busy commits=0 effects=0",
                  "GLENDA:NATIVE_SLICE principal=16385 seq=5"] if rival else []),
               "GLENDA:CHAIN_RESUME depth=3 frames=2 returned=1"] if resumed else []),
            *(["GLENDA:NATIVE_SLICE principal=16384 seq=9",
               "GLENDA:CHAIN_RETRY peer=16385 route=B commits=1 effects=1 child=denied samples=12 live=0",
               "GLENDA:NATIVE_SLICE principal=16385 seq=9"] if rival else []),
            *(['GLENDA:CHAIN_IRQ subject=first depth=3 continued=2'] if legacy else
              ["GLENDA:CHAIN_IRQ subject=carrier depth=3 continued=2",
               "GLENDA:CHAIN_ROOT carriers=2 tls=2 grants=5 private=denied" if rival else
               f"GLENDA:CHAIN_ROOT carriers=1 tls=1 grants={2 if resumed else 1} private=denied"]),
            *(["GLENDA:CHAIN_BIND routes=3 calls=16 withdrawn=3"] if schema in (RESUMED, BOUND) else []),
            "GLENDA:CHAIN_CALL trace=12343234321 reply=18 busy=2",
            "GLENDA:CHAIN_DENY cycle=1 alias=1 quota=1 pool=1 short=1 foreign=1 replay=0",
            *([] if legacy else [f"GLENDA:NATIVE_SLICE principal=16384 seq={13 if rival else 9 if resumed else 5}",
                                 *([f"GLENDA:CHAIN_STACK review=1 bytes={PEAKS[arch]} samples=105"]
                                   if schema in (STACK, SCHEMA) else []),
                                 *(["GLENDA:CHAIN_REVOKE order=432 unknown=3 effects=1 replay=0",
                                    f"GLENDA:CHAIN_BIND routes=3 calls={20 if rival else 19} withdrawn=3"]
                                   if schema in (REVOKED, SHADOW, STACK, SCHEMA) else []),
                                 f"GLENDA:CHAIN_DRAIN thread={2 if rival else 1} bindings=0"]),
            *(["GLENDA:CHAIN_STW entry=28 body=28 exit=24 retired=4 live=0"] if schema in (SHADOW, STACK, SCHEMA) else []),
            *("GLENDA:UNLOAD " + role for role in reversed(ROLES)),
            "GLENDA:USER_REPLY", "GLENDA:USER_CANCEL", "GLENDA:USER", "GLENDA:PASS"]


def verify(serial, arch, index, *, schema=SCHEMA):
    lines = serial.decode(errors="replace").splitlines()
    expected = events(arch, index, schema=schema)
    elapsed = 0
    for i, line in enumerate(lines):
        if line.startswith("GLENDA:NATIVE_SLICE"):
            match = SLICE.fullmatch(line)
            check(match is not None, "invalid chain carrier timing")
            run, wall = map(int, match.groups()[-2:])
            expired = schema in (RESUMED, REVOKED, SHADOW, STACK, SCHEMA) and match.group(2, 3) == ("16384", "5")
            elapsed += wall
            check(run <= wall and elapsed < 2_000_000_000, "chain wall deadline")
            check(run >= 64_000_000 if expired else 0 < run < 64_000_000, "wrong chain slice")
            lines[i] = match.group(1)
    check(sum(line.endswith(" cpus=1") for line in lines) == 1, "wrong CPU count")
    prefixes = ("GLENDA:NATIVE_", "GLENDA:CARRIER_INVARIANT", "GLENDA:CARRIER_TIMEOUT",
                "GLENDA:CARRIER_CLOCK", "GLENDA:CARRIER_WINDOW",
                "GLENDA:WATCH_", "GLENDA:NOTIFY_", "GLENDA:PROGRESS_", "GLENDA:WAIT_EXPIRED",
                "GLENDA:CHAIN", "GLENDA:GO_", "GLENDA:UNLOAD", "GLENDA:MODULE", "GLENDA:FAIL",
                "GLENDA:FAULT", "GLENDA:EXCEPTION", "GLENDA:RESIDENT")
    check([line for line in lines if line in expected or line.startswith(prefixes)] == expected,
          f"incomplete or mixed module evidence for {arch}")


def review(directory, evidence):
    report = json.loads((directory / "chain.json").read_bytes())
    boots = report.pop("boots")
    check(report == evidence and set(boots) == DIAGNOSTIC_ARCHES, "different chain build")
    for arch, summary in boots.items():
        serial = (directory / f"{arch}.log").read_bytes()
        check(summary["serial_sha256"] == digest(serial) and summary["cpus"] == 1
              and summary["memory_mib"] == 2048, "changed boot evidence")
        verify(serial, arch, evidence["index_sha256"], schema=evidence["schema"])
    print("Verified three chain transcripts against all twelve modules and the ESP")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", type=Path, default=TARGET)
    parser.add_argument("--release", action="store_true", help="verify optimized base kernels")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--output", type=Path)
    action.add_argument("--review", type=Path)
    version = parser.add_mutually_exclusive_group()
    for number, schema in enumerate((LEGACY, CARRIER, BOUND, RESUMED, REVOKED, SHADOW, STACK), 1):
        version.add_argument(f"--legacy-v{number}", dest="legacy", action="store_const",
                             const=schema, help=f"review version {number} only")
    args = parser.parse_args()
    if args.legacy and not args.review:
        parser.error("legacy schemas require --review")
    disk, evidence = inspect(args.target.resolve(), args.legacy or SCHEMA, release=args.release)
    print("Inspected chain ESP", evidence["esp_sha256"], flush=True)
    if args.review:
        review(args.review, evidence)
    if args.output:
        args.output.mkdir(parents=True, exist_ok=False)
        boots = {}
        for arch in ("aarch64", "riscv64", "x86_64"):
            serial, boots[arch] = boot(args.output, arch, disk, evidence["esp_sha256"])
            verify(serial, arch, evidence["index_sha256"], schema=evidence["schema"])
        report = dict(evidence, boots=boots)
        (args.output / "chain.json").write_text(json.dumps(report, indent=2) + "\n")
        review(args.output, evidence)


if __name__ == "__main__":
    main()
