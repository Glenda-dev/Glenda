#!/usr/bin/env python3
"""Verify signed apk installation and an empty second install on a real builder."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT/"tools/selfhost"))
import evidence
import rebuild
import packages
from console import clean, digest, require


def boot(args, disk, output, previous):
    output.mkdir(mode=0o700)
    resume = previous is not None
    report = dict(arch=args.arch, workload=args.workload, commit=args.commit, resume=resume)
    settings = SimpleNamespace(arch=args.arch, disk=disk, output=output, resume=resume,
                               memory_mib=args.memory_mib, interrupted=None, image=args.image)
    with rebuild.provision(settings, report) as client:
        probe = "git --version; " + ("make --version" if args.workload == "linux" else "rustc --version")
        tools = client.run("set -e; uname -m; " + probe, timeout=180)
        lines = tools.stdout.decode().splitlines()
        require(tools.returncode == 0 and len(lines) >= 3 and lines[0] == args.arch
                and lines[1].startswith("git version ")
                and lines[2].startswith("GNU Make " if args.workload == "linux" else "rustc "),
                "toolchain did not execute over SSH")
    rebuild.alpine.write(output/"report.json", report)
    launch, result, inputs, serial = evidence.boot(output/"builder", args.arch)
    require(launch["image"] == digest(args.image/"glenda.img")
            and launch["manifest"] == digest(args.image/"boot.index")
            and result["layer"] == digest(disk) and report["builder"] == result, "changed boot or layer")
    added = evidence.package_evidence(output, report, inputs, serial)
    if resume:
        require(previous["final_layer"] == launch["layer"] and not added, "changed volume or reinstallation")
    else:
        require(set(rebuild.BUILD_TOOLS[args.workload]) <= added.keys(), "incomplete toolchain")
    db = evidence.disk_cat(disk, "/lib/apk/db/installed")
    require(all(f"P:{name}\nV:{version}\n".encode() in db for name, version in added.items()),
            "installed database mismatch")
    auth = sp.run(["debugfs", "-R", "stat /root/.ssh", disk], check=True, capture_output=True,
                  env=dict(os.environ, LC_ALL="C"))
    require(not auth.stdout and b"File not found" in auth.stderr, "stale temporary authorization")
    return dict(serial=result["serial"], initial_layer=launch["layer"], final_layer=result["layer"],
                ssh_log=report["apk_ssh_sha256"], apk_db=sha256(db).hexdigest(),
                packages=len(added), tools=lines[:3], before=evidence.fsck(output/"before.fsck"),
                after=evidence.fsck(output/"after.fsck"), authorization_removed=True)


def revision(value):
    if not re.fullmatch("[0-9a-f]{40}", value):
        raise argparse.ArgumentTypeError("expected a full lowercase commit")
    return value


def read(path):
    def unique(items):
        require(len(dict(items)) == len(items), "duplicate JSON field")
        return dict(items)
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def check_launch(command, image, memory):
    for option, value in (("-m", str(memory)), ("-smp", "1"), ("-accel", "tcg")):
        require(command.count(option) == 1 and command[command.index(option)+1] == value,
                "unexpected builder settings")
    drives = [command[i+1] for i, arg in enumerate(command) if arg == "-drive"]
    roots = [arg for arg in drives if arg.startswith("if=none,format=raw,id=root,file=")]
    require("-snapshot" not in command and len(roots) == 1 and roots[0].endswith("/root.ext4")
            and f"if=none,format=raw,readonly=on,id=esp,file={image}/glenda.img" in drives,
            "wrong builder storage")
    return roots[0]


def check_serial(inputs, serial, resume, arch):
    commands = [row["data"].split("; printf ", 1)[0] for row in inputs]
    # package_evidence has already validated the temporary key and readiness command.
    name = commands[-7].split("$(cat ")[-1].removesuffix(".proc)")
    public = commands[-10].split("'")[1]
    require(re.fullmatch("/run/glenda-ssh-[a-f0-9]{12}", name)
            and re.fullmatch(evidence.interrupted_builder.PUBLIC, public), "wrong authorization")
    expected = [
        "echo nameserver 10.0.2.3 > /etc/resolv.conf",
        "apk verify " + " ".join(rebuild.indexes(arch)),
        *([] if resume else [rebuild.PRISTINE]),
        rebuild.BOOTSTRAP, evidence.interrupted_builder.CREATE,
        f"echo '{public}' >/root/.ssh/authorized_keys",
        f"dropbearkey -t ed25519 -f {name}",
        f"/usr/sbin/dropbear -F -E -s -j -k -p 10.0.2.15:2222 -r {name} >{name}.log 2>&1 & echo $! >{name}.proc",
        f"sleep 1 && kill -0 $(cat {name}.proc)",
        f"kill $(cat {name}.proc) || ! kill -0 $(cat {name}.proc)",
        "test ! -L /root/.ssh && (cd -P /root/.ssh && test ! -L authorized_keys && "
        'test -f authorized_keys && test "$(stat -c %h authorized_keys)" = 1 && '
        f"echo '{public}' | cmp -s - authorized_keys && rm authorized_keys) && rmdir /root/.ssh",
        f"rm -f {name} {name}.pub {name}.log {name}.proc",
        f"test ! -e {name} && test ! -e /root/.ssh && test ! -L /root/.ssh",
        "sync", "exit 0\n",
    ]
    require(commands == expected and serial.count(b"GLENDA:ROOT_DEVICE bytes=4294967296") == 1
            and b"GLENDA:DENIED" not in serial, "unexpected builder session")
    for command in commands[:-1]:
        evidence.invocation(inputs, serial, command)
    return rebuild.daemon_packages(evidence.invocation(inputs, serial, rebuild.BOOTSTRAP), resume)


def check_stage(path, arch, workload, added, tools):
    lines = path.read_text().splitlines()
    names = packages.tool_names(arch, linux=workload == "linux")
    # This fixture stages eight additional archives beyond the fresh transaction.
    require(len(lines) == 6 and lines[0].startswith("gpgv: Signature made ")
            and lines[1].startswith("gpgv: ") and lines[2].startswith("gpgv: Good signature from ")
            and lines[-1] == f"{arch} 4 GiB staged fsck passed"
            and re.fullmatch(rf"{arch} {len(added)+8} packages, \d+ MiB compressed, \d+ MiB installed", lines[3])
            and sorted(lines[4].split()) == sorted(f"{n}={added[n]}" for n in names),
            "wrong staged inventory")
    git = added["git"].rsplit("-r", 1)[0]
    tool = added["make" if workload == "linux" else "rust"].rsplit("-r", 1)[0]
    pattern = ("GNU Make " + re.escape(tool) if workload == "linux" else
               rf"rustc {re.escape(tool)} \([a-f0-9]{{9}} \d{{4}}-\d\d-\d\d\) "
               rf"\(Alpine Linux Rust {re.escape(added['rust'])}\)")
    require(len(tools) == 3 and tools[:2] == [arch, f"git version {git}"]
            and re.fullmatch(pattern, tools[2]), "unexpected tool probe")


def replay_boot(directory, identity, product, image, phase, observed):
    builder = directory/"builder"
    launch, result, inputs, serial = evidence.boot(builder, identity["arch"], product)
    root = check_launch(launch["command"], image, identity["memory_mib"])
    require(clean(serial) == (builder/"console.log").read_bytes(), "changed console")
    resume = phase == "resume"
    report = read(directory/"report.json")
    log = directory/rebuild.SSH_LOG
    expected = dict(arch=identity["arch"], workload=identity["workload"], resume=resume,
                    commit=identity["bootstrap_commit"], bootstrap=product["image"],
                    builder=result, apk_ssh_sha256=digest(log))
    require(json.dumps(report, sort_keys=True) == json.dumps(expected, sort_keys=True), "wrong installation report")
    added = evidence.package_evidence(directory, report, inputs, serial)
    daemon = check_serial(inputs, serial, resume, identity["arch"])
    require(bool(added) != resume, "unexpected package transaction")
    total = read(log)["steps"][0]["stdout"].splitlines()[-1]
    for name in ("before", "after"):
        fsck = directory/f"{name}.fsck"
        last = fsck.read_text().splitlines()[-1]
        require(last.startswith("alp-" + identity["arch"] + ": ") and last.endswith("/1048576 blocks"),
                "wrong fsck volume")
    row = dict(serial=result["serial"], initial_layer=launch["layer"], final_layer=result["layer"],
               ssh_log=digest(log), apk_db=observed["apk_db"], packages=len(added), tools=observed["tools"],
               before=evidence.fsck(directory/"before.fsck"), after=evidence.fsck(directory/"after.fsck"),
               authorization_removed=True)
    require(evidence.HEX.fullmatch(row["apk_db"]) and row == observed
            and type(observed["packages"]) is int and observed["authorization_removed"] is True,
            "wrong boot summary")
    row.update(launch=digest(builder/"launch.json"), inputs=digest(builder/"input.json"),
               result=digest(builder/"result.json"), report=digest(directory/"report.json"),
               serial_added=len(daemon), ssh_added=len(added)-len(daemon))
    return row, root, added, total


def replay_pair(directory, arch, workload, args, product):
    require({p.name for p in directory.iterdir()} == {"first", "resume", "summary.json", "stage.log"}
            and not any(p.is_symlink() for p in directory.rglob("*")), "unexpected run files")
    for path in directory.glob("*/builder/*.json"):
        read(path)
    record = read(directory/"summary.json")
    identity = dict(arch=arch, workload=workload, memory_mib=args.memory_mib,
                    bootstrap_commit=args.commit, image=product["image"])
    require(record == dict(identity, first=record["first"], resume=record["resume"]), "wrong run identity")
    first, root, added, total = replay_boot(directory/"first", identity, product, args.image,
                                            "first", record["first"])
    resume, second_root, _, second_total = replay_boot(directory/"resume", identity, product, args.image,
                                                       "resume", record["resume"])
    # The 4 GiB Alpine base in this fixture contains 27 installed packages.
    expected = 102 if workload == "linux" else (133 if arch == "riscv64" else 134)
    require(len(added) == expected and root == second_root and first["final_layer"] == resume["initial_layer"]
            and first["after"] == resume["before"] and first["apk_db"] == resume["apk_db"]
            and first["tools"] == resume["tools"] and first["serial"] != resume["serial"]
            and total == second_total and total.endswith(f" in {len(added)+27} packages"),
            "broken restart chain")
    check_stage(directory/"stage.log", arch, workload, added, first["tools"])
    driver = directory.with_suffix(".log")
    intro = f"Booting builder {arch}\n{arch} {workload} "
    require(driver.read_text() == intro + f"installed {len(added)}\n" + intro + "same-volume restart passed\n",
            "unexpected driver log")
    return dict(arch=arch, workload=workload, first=first, resume=resume,
                summary=digest(directory/"summary.json"), stage=digest(directory/"stage.log"),
                driver=digest(driver))


def matrix(roots):
    pairs = {f"{a}-{w}": (a, w) for a in sorted(evidence.ARCHES) for w in sorted(rebuild.BUILD_TOOLS)}
    found = {}
    for root in roots:
        entries = list(root.iterdir())
        runs = {p.name: p for p in entries if p.is_dir()}
        require(runs and runs.keys() <= pairs.keys() and not found.keys() & runs.keys()
                and all(not p.is_symlink() for p in entries)
                and {p.name for p in entries} == runs.keys() | {n+".log" for n in runs},
                "unexpected or duplicate run")
        found.update(runs)
    require(found.keys() == pairs.keys(), "incomplete installation matrix")
    return [(found[name], *pair) for name, pair in pairs.items()]


def replay(args):
    revision(args.commit)
    runs = matrix(args.replay)
    product = rebuild.alpine.inspect(args.image, [])
    require(set(product["slices"]) == evidence.ARCHES, "incomplete bootstrap")
    return dict(bootstrap_commit=args.commit, image=product["image"], manifest=product["manifest"],
                memory_mib=args.memory_mib, volume_gib=4, hash="sha256",
                scope="Replay of retained logs and reports. Layer hashes, installed database hashes, "
                      "tool probes and on-disk authorization removal are live observations. "
                      "Deleted work volumes were not reread.",
                runs=[replay_pair(directory, a, w, args, product) for directory, a, w in runs])


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", nargs="?", choices=sorted(evidence.ARCHES))
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--commit", type=revision, required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--workload", choices=sorted(rebuild.BUILD_TOOLS))
    parser.add_argument("--memory-mib", type=int, default=12288)
    parser.add_argument("--replay", type=Path, nargs="+", metavar="ROOT",
                        help="offline only, read complete arch-workload directories and sibling driver logs")
    args = parser.parse_args()
    if args.replay:
        if args.arch or args.output or args.workload:
            parser.error("live boot options cannot be combined with --replay")
        try:
            args.image = args.image.resolve(strict=True)
            result = replay(args)
        except Exception:
            parser.error("installation replay failed")
        print(json.dumps(result, indent=2, sort_keys=True))
        return
    if not (args.arch and args.output and args.workload):
        parser.error("live run requires arch, --output and --workload")
    args.output = args.output.resolve()
    args.image = args.image.resolve(strict=True)
    args.output.mkdir(parents=True, mode=0o700)
    with tempfile.TemporaryDirectory() as work:
        disk = Path(work).resolve()/"root.ext4"
        cmd = [sys.executable, "-B", ROOT/"tools/selfhost/volume.py", args.arch, "--size", "4", "--output", disk]
        if args.workload == "linux":
            cmd.append("--linux")
        with (args.output/"stage.log").open("xb") as log:
            sp.run(cmd, check=True, stdout=log, stderr=sp.STDOUT)
        first = boot(args, disk, args.output/"first", None)
        print(args.arch, args.workload, "installed", first["packages"], flush=True)
        resume = boot(args, disk, args.output/"resume", first)
        require(first["apk_db"] == resume["apk_db"] and first["tools"] == resume["tools"],
                "apk inventory or tools changed after restart")
    record = dict(arch=args.arch, workload=args.workload, memory_mib=args.memory_mib,
                  bootstrap_commit=args.commit, image=digest(args.image/"glenda.img"), first=first, resume=resume)
    (args.output/"summary.json").write_text(json.dumps(record, indent=2, sort_keys=True)+"\n")
    print(args.arch, args.workload, "same-volume restart passed")


if __name__ == "__main__":
    main()
