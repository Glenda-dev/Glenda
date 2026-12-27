#!/usr/bin/env python3
"""Boot and audit Glenda on a fresh set of writable Alpine trial volumes."""
from concurrent.futures import ProcessPoolExecutor, as_completed
from datetime import datetime, timezone
from collections import Counter
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import struct
import subprocess as sp
import sys
import time
import tomllib
import traceback

sys.dont_write_bytecode = True
from console import ROOT, TARGET, IMAGE, TRACE, digest, require
from console import products as binaries
sys.path.insert(0, str(ROOT / "tools/alpine"))
import media
import system
import recovery
import prepare_base
from network import accept as local, faults
from wire import accept as external

ARCHES = ("aarch64", "riscv64")
THREE = (*ARCHES, "x86_64")
SUPPORTED = (*THREE, "loongarch64")


def complete_set(arches):
    return set(arches) in (set(ARCHES), set(THREE), {*ARCHES, "loongarch64"}, set(SUPPORTED))


def platform_for(arches, accelerator="tcg"):
    if "loongarch64" in arches:
        others = set(arches) - {"loongarch64"}
        prefix = platform_for(others, accelerator) + " + " if others else ""
        return prefix + "QEMU TCG loongarch64 virt / modern virtio-pci"
    if "x86_64" not in arches:
        return "QEMU TCG virt / modern virtio-mmio"
    require(accelerator in ("tcg", "kvm"), "unknown AMD64 accelerator")
    return f"QEMU TCG virt / modern virtio-mmio + {accelerator.upper()} q35 / modern virtio-pci"


def machine_for(arch):
    return "q35" if arch == "x86_64" else "virt"


TESTS = {"system":"system.json", "recovery":"recovery.json", "N1":"n1.json", "N2":"n2.json",
         **{name:"failure.json" for name in faults.CASES}}
BOOT_COUNT = {"system":3, "recovery":2, "N1":5, "N2":2, **dict.fromkeys(faults.CASES,3)}


def read(path):
    return json.loads(path.read_bytes())


def write(path, data):
    temp = path.with_suffix(".partial")
    temp.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")
    temp.replace(path)


def revision():
    def git(*args):
        return sp.check_output(["git", *args], cwd=ROOT)

    # HEAD alone does not identify an in-progress working tree. Include
    # untracked source files and symlinks. Never traverse ignored outputs.
    names = git("ls-files", "-z", "--cached", "--others", "--exclude-standard")
    source = hashlib.sha256()
    count = 0
    for name in sorted(set(names.split(b"\0")) - {b""}):
        # Narrative implementation reports may be updated with the run's
        # own digest. Only the frozen design is an input to this revision.
        if name.startswith(b"docs/implementation/") or name == b"README.md":
            continue
        path = ROOT / os.fsdecode(name)
        if path.is_symlink():
            data = b"L" + os.fsencode(os.readlink(path))
        elif path.is_file():
            data = (b"X" if path.stat().st_mode & 0o111 else b"F") + path.read_bytes()
        else:
            data = b"D"
        source.update(name + b"\0" + hashlib.sha256(data).digest())
        count += 1
    return dict(commit=git("rev-parse","HEAD").decode().strip(),
                worktree_sha256=source.hexdigest(), entries=count,
                modified=bool(git("status","--porcelain","-uno") or
                              git("ls-files","--others","--exclude-standard")))


def verify_bindings(manifest, resolved):
    """Recompute the signed catalog and link masks without trusting a build log."""
    policy = manifest["bindings"]
    require(len(resolved) == len(policy["routes"]) == 27 and
            hashlib.sha256(json.dumps(resolved, indent=2).encode()).hexdigest() == policy["catalog"],
            "binding catalog mismatch")
    require(len({row["digest"] for row in resolved.values()}) == 1, "inconsistent IDL schema")
    names = {m["name"] for m in manifest["modules"]}
    require(len(names) == 24, "incomplete module set")
    for port, row in resolved.items():
        caller, provider = port.split("/")
        methods = row["methods"]
        require(caller in names and provider in names and caller != provider and
                row["provider"] == provider+"/resident" and
                row["interface"] == "glenda.resident." +
                "".join(part.capitalize() for part in provider.split("-")) + "@1.0.0" and
                re.fullmatch("[0-9a-f]{64}", row["digest"]) and
                methods and methods == sorted(set(methods)) and
                all(type(n) is int and 1 <= n < 64 for n in methods), "bad resolved binding")


def verify_services(serial, product):
    # Require the identity of every loaded slot on every boot, including
    # the missing-root negative case. Check the masks against the actual
    # slot assignment rather than copying a second ABI table into Python.
    policy = product["catalog"]["bindings"]
    marker = f"GLENDA:BINDINGS edges=27 catalog={policy['catalog']}".encode()
    require(serial.count(marker) == 1 and serial.count(b"GLENDA:APPROVED") == 1,
            "missing or duplicate resident authority")
    loaded = re.findall(rb"GLENDA:RESIDENT ([a-z0-9-]+) h=(\d+) entry=0x[0-9a-f]+", serial)
    roles = {name.decode():int(handle) for name,handle in loaded}
    require(len(loaded) == len(roles) == 24 and set(roles.values()) == set(range(1,25))
            and set(roles) == {m["name"] for m in product["catalog"]["modules"]},
            "module role identity")
    routes = []
    for key, row in product["resolved"].items():
        caller, provider = key.split("/")
        routes.append([roles[caller], roles[provider], sum(1 << n for n in row["methods"])])
    require(sorted(routes) == policy["routes"], "runtime service bindings")


def inspect(image, arches):
    """Bind the signed product manifest to actual ESP bytes and ELF products."""
    disk = image/"glenda.img"
    partitions = json.loads(sp.check_output(["sfdisk","-J",disk]))["partitiontable"]
    part, = partitions["partitions"]
    require(partitions["label"] == "gpt" and part["start"] == 2048 and
            part["type"].upper() == "C12A7328-F81F-11D2-BA4B-00A0C93EC93B", "wrong ESP")
    index = image/"boot.index"
    require(media.read(disk, "Glenda/boot.index") == index.read_bytes(), "stale boot manifest")
    manifest = read(index)
    resolved = read(image/"bindings.json")
    verify_bindings(manifest, resolved)
    require(manifest["bindings"]["catalog"] == digest(image/"bindings.json"),
            "noncanonical binding catalog")
    slices = read(image/"slices.json")
    require(set(arches) <= set(slices) <= set(SUPPORTED), "missing or unknown ISA")
    products = {}
    for arch in sorted(slices):
        machine, loader, firmware, variables = media.PLATFORMS[arch]
        require(slices[arch]["machine"] == machine and slices[arch]["loader"] == loader
                and digest(image/loader) == slices[arch]["loader_sha256"]
                and media.read(disk, "EFI/BOOT/"+loader) == (image/loader).read_bytes(),
                "UEFI loader identity")
        preset = ROOT/f"config/{arch}-alpine.toml"
        cfg = tomllib.loads(preset.read_text())
        require(cfg["bindings"] == {key:row["provider"] for key,row in resolved.items()},
                "wrong product bindings")
        require(sorted(cfg["modules"]) == [m["name"] for m in manifest["modules"]]
                and all(m["mode"] == "kernel" for m in manifest["modules"])
                and cfg["qemu"] == {"cpus":4, "machine":machine_for(arch), "memory-mib":2048},
                "defconfig or service set mismatch")
        ident = dict(preset_sha256=digest(preset), qemu=cfg["qemu"],
                     product=cfg["product"], elfs={})
        if arch in arches:
            code, variables = media.firmware_paths(arch)
            ident.update(firmware=digest(code),
                         variables=digest(variables),
                         emulator=sp.check_output([*media.qemu_command(arch), "--version"],
                                                  text=True).splitlines()[0])
        products[arch] = ident
    for item in [dict(file=manifest["kernel"],sha256=manifest["sha256"])] + manifest["modules"]:
        name = item["file"]
        require(re.fullmatch(r"kernel\.fatelf|m\d{7}\.fat", name), "non-product path")
        fat = media.read(disk, "Glenda/"+name)
        require(hashlib.sha256(fat).hexdigest() == item["sha256"] == digest(image/name)
                and struct.unpack_from("<IHBB",fat) == (0x1F0E70FA,1,len(slices),0), "bad FatELF")
        end = 8+24*len(slices)
        for i,arch in enumerate(sorted(slices, key=lambda a: media.PLATFORMS[a][0])):
            isa = media.PLATFORMS[arch][0]
            cpu,abi,ver,width,endian,pad,start,length = struct.unpack_from("<HBBBBHQQ",fat,8+24*i)
            require((cpu,abi,ver,width,endian,pad) == (isa,0,0,2,1,0) and
                    start >= end and start % 4096 == 0 and length >= 64, "bad FatELF record")
            end = start+length
            elf = fat[start:end]
            path = f"kernel/{item['name']}/module.elf" if "name" in item else "system/kernel.elf"
            binary = binaries(image, arch)/path
            require(len(elf) == length and elf == binary.read_bytes()
                    and struct.unpack_from("<H",elf,18)[0] == isa, "mismatched ELF " + path)
            products[arch]["elfs"][path] = digest(binary)
        require(end == len(fat), "trailing FatELF data")
    return dict(image=digest(disk), manifest=digest(index), catalog=manifest, resolved=resolved, slices=slices,
                products=products, platform=platform_for(slices, os.getenv("GLENDA_X86_ACCEL", "tcg")))


def verify_resources(launch, qemu, data, completed):
    cmd = launch.get("command")
    cpus = qemu["cpus"]
    for option, expected in (("-smp", cpus), ("-m", qemu["memory-mib"])):
        require(isinstance(cmd, list) and cmd.count(option) == 1 and
                cmd[cmd.index(option)+1:cmd.index(option)+2] == [str(expected)],
                "launch disagrees with preset " + option)
    lines = re.findall(rb"(?m)^(?:root=|online=|GLENDA:DISPATCH_SET|GLENDA:CPU_RETIRED)[^\r\n]*", data)
    roots = [x for x in lines if x.startswith(b"root=")]
    require(len(roots) == 1 and roots[0].endswith(f" cpus={cpus}".encode()), "firmware CPU count")
    online = [x for x in lines if x.startswith(b"online=")]
    if cpus > 1 or online:
        require(len(online) == 1 and re.fullmatch(rb"online=%d boot_hwid=[0-9]+" % cpus,
                                                  online[0]), "online CPU count")
    events = [x for x in lines if x.startswith(b"GLENDA:")]
    # Archived single-CPU presets predate dispatch records.
    if completed and (cpus > 1 or events):
        require(events == [b"GLENDA:DISPATCH_SET cpus=%d first=0 offline=256" % cpus,
                           b"GLENDA:CPU_RETIRED count=%d" % cpus], "CPU dispatch or retirement")


def records_for(arch, folder, case, product, *, histogram=None):
    records = {}
    missing = Counter()
    for log in sorted(folder.rglob("serial.log")):
        directory = log.parent
        name = directory.relative_to(folder).as_posix()
        result, launch = read(directory/"result.json"), read(directory/"launch.json")
        require(result["serial"] == digest(log) and launch["arch"] == arch and
                all(launch[key] == product[key] for key in ("image","manifest")),
                "boot record identity mismatch " + str(log))
        data = log.read_bytes()
        verify_services(data, product)
        absent = case == "system" and name == "missing"
        cut = case == "recovery" and name == "A" or case == "interruption" and name == "attempt"
        verify_resources(launch, product["products"][arch]["qemu"], data, not absent and not cut)
        if not absent:
            require(b"GLENDA:ROOT_AUTHORIZED epoch=" in data and
                    not re.search(rb"GLENDA:(?:DENIED|FAIL|FAULT|EXCEPTION|BLOCK_ERROR)", data),
                    "unauthorized call or trap " + str(log))
            if not cut:
                require(result["returncode"] == 0 and b"GLENDA:ENVIRONMENT_REAPED" in data
                        and b"GLENDA:MEMORY_RETURNED bytes=132120576" in data,
                        "incomplete service shutdown " + str(log))
        errors, calls = Counter(), Counter()
        first = None
        for event in TRACE.finditer(data):
            op = int(event[2])
            if op == 1000 and first is None and event[1] == b"1":
                first = int(event[3], 16)
            if op < 1000:
                calls[op] += 1
                value = int(event[5], 16)
                require(value < 2**64, "invalid syscall return width")
                if histogram is not None:
                    # Linux reserves the last 4095 native word values for
                    # errno. Other high-bit values need not be errors.
                    histogram[op, value >= 2**64 - 4095] += 1
                if value == 2**64-38:
                    errors[op] += 1
        if absent:
            require(not calls and first is None, "user execution without a root")
        else:
            require(first is not None and first == next(iter(calls), None) and
                    all(calls[n] for n in ((0, 1) if arch == "x86_64" else (63, 64))), "missing syscall return trace " + str(log))
        missing.update(errors)
        records[name] = dict(serial=result["serial"], seconds=result["seconds"],
                             end=result["returncode"], before=launch["layer"],
                             after=result["layer"], enosys=dict(errors),
                             first_syscall=first, syscall_returns=calls.total(),
                             syscall_numbers=sorted(calls))
    require(len(records) == BOOT_COUNT[case], f"incomplete {case} boot records")
    return records, missing


def transcript(arch, folder, case, product):
    records, missing = records_for(arch, folder, case, product)
    write(folder/"transcripts.json", records)
    require(not missing, f"ENOSYS encountered {dict(missing)}")
    return len(records)


def evidence_digest(folder):
    """Bind relative names and bytes of the retained evidence to acceptance.json."""
    tree = hashlib.sha256()
    for path in sorted(folder.rglob("*")):
        require(not path.is_symlink(), "symlink in report")
        if path.is_dir() or path == folder/"acceptance.json" or path.suffix == ".ext4":
            continue
        require(path.is_file() and path.name != "server.key", "unexpected report entry")
        tree.update(path.relative_to(folder).as_posix().encode() + b"\0")
        tree.update(bytes.fromhex(digest(path)))
    return tree.hexdigest()


def cleanup(folder, keep_layers):
    # Only delete files under the job directory that this invocation just
    # created. Per-run private keys have no diagnostic purpose after TLS.
    for path in folder.rglob("server.key"):
        path.unlink()
    if not keep_layers:
        for path in folder.rglob("*.ext4"):
            path.unlink()


def external_blocker(folder):
    """Only diagnose after a failed guest request. Host success awards no credit."""
    try:
        lines = (folder/"install/commands.jsonl").read_text().splitlines()
        last = json.loads(lines[-1])
        request = last["command"]
        network = request in ("/wire unreachable", "/wire timeout", "apk update",
                              "apk add openssl", "apk fetch -o /root openssl")
        if not network or not last["exit"] or not re.search(
                r"temporary (?:error|failure)|network unreachable|timed out|"
                r"could not resolve|try again|name does not resolve", last["output"], re.I):
            return None
        if re.search(r"certificate|signature|no space left|permission denied", last["output"], re.I):
            return None
        # Use a bounded diagnostic with no host credentials or proxy. TLS,
        # signature and transport implementation failures remain failures.
        probe = sp.run(["curl", "-q", "--noproxy", "*", "--max-time", "10",
                        "--connect-timeout", "5", "-4", "--head", "--silent",
                        "--output", os.devnull, external.REPOS[0] + "/"], timeout=15)
        if probe.returncode in (6, 7, 28):
            return dict(host=external.HOST, curl_exit=probe.returncode,
                        guest_request=request, guest_exit=last["exit"])
    except (OSError, ValueError, KeyError, IndexError, sp.TimeoutExpired):
        pass
    return None


def exercise(arch, case, folder, image, offline, product, keep_layers):
    start = time.monotonic()
    try:
        if case in faults.CASES:
            evidence = faults.check(arch,case,folder,image,offline)
            require(evidence["publication"]["decision"] == "denied" and
                    evidence["original_db"] == evidence["active_db"] and evidence["fsck"] == 0,
                    "unsafe failed package deployment")
        else:
            check = {"system":system.check, "recovery":recovery.check,
                     "N1":local.check, "N2":external.check}[case]
            evidence = check(arch,folder,image,offline)
        require(evidence["arch"] == arch, "architecture mismatch")
        report = folder / TESTS[case]
        require(report.is_file(), "missing evidence " + str(report))
        boots = transcript(arch, folder, case, product)
        result = dict(status="pass", boots=boots, sha256=digest(report),
                      evidence=str(report.relative_to(folder.parents[1])))
        if case == "system":
            result["gates"] = {k:"pass" for k in ("A1","A2","A3","B1","B2") if k in evidence}
            require(len(result["gates"]) == 5 and evidence.get("missing_root"), "partial boot gates")
        if case == "N2":
            result["package"] = "openssl-" + evidence["package"]["version"]
        if case == "N1":
            result["packages"] = local.VERSIONS
        if case in faults.CASES:
            result.update(unchanged_candidate=evidence["unchanged"], published=False,
                          apk_status=evidence.get("apk_status"))
    except Exception as exc:
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        (folder/"exception.log").write_text(traceback.format_exc())
        result = dict(status="fail", error=str(exc), log=f"{arch}/{case}/exception.log")
        if case == "N2" and (blocker := external_blocker(folder)):
            result.update(status="blocked", external=blocker)
    finally:
        cleanup(folder,keep_layers)
    result["seconds"] = round(time.monotonic()-start,2)
    return result


def run(args):
    arches = args.arch or sorted(read(args.image/"slices.json"))
    require(len(set(arches)) == len(arches), "duplicate ISA")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ") + "-" + secrets.token_hex(3)
    destination = (args.output or TARGET/"reports/alpine"/stamp).absolute()
    require(destination.is_relative_to(TARGET) and destination == destination.resolve(),
            "use a fresh report directory inside target")
    destination.mkdir(mode=0o700,parents=True,exist_ok=False)
    print("Alpine evidence", destination, flush=True)
    image = args.image.resolve()
    before = revision()
    product = inspect(image, arches)
    write(destination/"product.json",product)
    plan = ["system", "N1", *(["N2"] if args.live else []), "recovery", *faults.CASES]
    result = dict(revision=before, product_sha256=digest(destination/"product.json"),
                  image=product["image"], manifest=product["manifest"], started=stamp,
                  fixture_cache_only=args.offline, live=args.live,
                  platform=product["platform"], physical="not-run", tests={})
    summary = destination/"acceptance.json"
    for arch in arches:
        directory = destination/arch
        directory.mkdir(mode=0o700)
        base = TARGET/"alpine"/arch
        meta = prepare_base.audit(arch, base, TARGET/"alpine/packages", directory)
        require(digest(base/"system.ext4") == meta["initial_sha256"] and
                meta["arch"] == arch and "VALIDSIG" in meta["signature"], "unverified source")
        write(directory/"fixture.json",meta)
        probe = read(base/"probe-evidence/manifest.json")
        expected = {name:digest(ROOT/"tests/alpine/probe"/name)
                    for name in ("probe.c","network.c","probe.h")}
        require(probe["source_sha256"] == expected and probe["probe_sha256"] == digest(base/"probe"),
                "stale dynamic probe, rebuild the fixture")
        write(directory/"probe.json",probe)
        result["tests"][arch] = {k:{"status":"pending" if k in plan else "not-run"} for k in TESTS}
    write(summary,result)
    # Fault injection is local to one fixture process. Each job gets an
    # independent environment, GDB socket, pflash and disk lifetime.
    with ProcessPoolExecutor(max_workers=args.jobs) as pool:
        work = {pool.submit(exercise,arch,case,destination/arch/case,image,args.offline,
                            {k:product[k] for k in ("image","manifest","catalog","resolved")},args.keep_layers):(arch,case)
                for case in plan for arch in arches}
        for future in as_completed(work):
            arch,case = work[future]
            completion = future.result()
            result["tests"][arch][case] = completion
            print(arch,case,completion["status"],completion.get("error",""),flush=True)
            write(summary,result)
    require(inspect(image,arches) == product,"media changed during acceptance")
    for arch in arches:
        original = read(destination/arch/"fixture.json")
        require(digest(TARGET/"alpine"/arch/"system.ext4") == original["initial_sha256"],
                "fixture changed during acceptance")
    result["finished"] = datetime.now(timezone.utc).isoformat()
    result["boot_count"] = sum(v.get("boots",0) for tests in result["tests"].values() for v in tests.values())
    result["same_revision"] = revision() == before
    passed = all(tests[k]["status"] == "pass" for tests in result["tests"].values() for k in plan)
    result["status"] = ("pass" if args.live else "incomplete") if passed else "fail"
    states = {tests[k]["status"] for tests in result["tests"].values() for k in plan}
    if "blocked" in states and states <= {"pass", "blocked"}:
        result["status"] = "blocked"
    if not result["same_revision"]:
        result["status"] = "changed-source"
    if result["status"] == "pass":
        result["evidence_sha256"] = evidence_digest(destination)
    write(summary,result)
    if result["status"] == "pass" and set(arches) == set(product["slices"]) and set(ARCHES) <= set(arches):
        # Reopen all evidence in a fresh process. Use this invocation's exact
        # directory even when another test completes in parallel.
        public = destination.with_name(destination.name + "-public.json")
        try:
            sp.run([sys.executable, "-B", ROOT/"tests/alpine/audit.py", destination,
                    "--sha256", digest(summary), "--authenticate", "--output", public], check=True)
        except (OSError, sp.CalledProcessError):
            result["status"] = "audit-failed"
            write(summary, result)
            raise
        print("Audited Alpine summary", public, flush=True)
    print(result["status"], result["boot_count"], "checked boots", summary,flush=True)
    return 0 if passed and result["same_revision"] else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=SUPPORTED, action="append", help="default all image slices")
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, default=os.getenv("GLENDA_ALPINE_OUTPUT"),
                        help="new evidence directory under target (default GLENDA_ALPINE_OUTPUT or timestamp)")
    parser.add_argument("--offline", action="store_true", help="use only cached host build inputs")
    parser.add_argument("--live", action="store_true", help="also require real public Alpine CDN access from the guest")
    parser.add_argument("--keep-layers",action="store_true", help="retain test volumes privately for local inspection")
    parser.add_argument("--jobs", type=int, choices=range(1,9), default=2)
    sys.exit(run(parser.parse_args()))
