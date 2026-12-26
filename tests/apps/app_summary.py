#!/usr/bin/env python3
"""Replay the complete seven-application Alpine matrix without starting guests."""
import argparse
import bz2
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess as sp
import sys
from unittest.mock import patch

sys.dont_write_bytecode = True
if __package__:
    from . import run
else:
    import run
from console import PLATFORMS, TARGET, TRACE, check_fixture_fsck, clean, clean_interval, command_interval, digest, require

ARCHES = {"aarch64": 183, "riscv64": 243, "x86_64": 62}
MACHINES = {**ARCHES, "loongarch64": 258}
PHASES = ("install", "reboot")
PAYLOAD = (run.PAYLOAD + "\n").encode()
HASH = r"[0-9a-f]{64}"


def unique(items):
    obj = dict(items)
    require(len(obj) == len(items), "duplicate JSON field")
    return obj


def load(path):
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def repository_fields(report):
    # Official runs predate mirror selection and have no repository field.
    if run.REPO == run.guest_repository("official"):
        require("repository" not in report, "unexpected repository")
        return {}
    require(report.get("repository") == run.REPO, "repository mismatch")
    return {"repository": run.REPO}


def repository_evidence(report, directory, inputs=None, raw=None):
    """Bind a mirrored install to the selected repository and successful update.

    OpenSSH retains only the command log. Other workloads retain serial evidence.
    """
    fields = repository_fields(report)
    path = directory / "commands.jsonl"
    if not fields and not path.exists():
        return fields  # Older official summaries did not require a command log.
    commands = [json.loads(line, object_pairs_hook=unique) for line in path.read_bytes().splitlines()]
    writes = [row for row in commands if row["command"].endswith(">/root/main.repo")]
    if not fields and not writes:
        return fields
    echo = f"echo {run.REPO} >/root/main.repo"
    require(len(writes) == 1 and writes[0]["command"] == echo and writes[0]["exit"] == 0,
            "repository command mismatch")
    if not fields:
        return fields
    update = run.APK + "update"
    updates = [row for row in commands if row["command"] == update]
    require(1 <= len(updates) <= 3 and commands.index(writes[0]) < commands.index(updates[0])
            and all(type(row["exit"]) is int for row in updates)
            and updates[-1]["exit"] == 0 and all(row["exit"] != 0 for row in updates[:-1]),
            "missing or repeated successful update")
    for row in updates[:-1]:
        require("TLS: unspecified error" in row["output"] and not re.search(
            r"signature|certificate|permission denied|no space", row["output"], re.I),
            "non-retryable index failure")
    output = updates[-1]["output"]
    if inputs is not None:
        _, status = command_interval(inputs, raw, echo)
        require(status[1] == "0", "repository setup failed")
        # A TLS retry repeats the command. Match each attempt to its own tag.
        positions = [i for i, row in enumerate(inputs) if row["data"].startswith(update + ";")]
        require(len(positions) == len(updates) and positions[-1]+1 < len(inputs), "missing update")
        for i, row in zip(positions, updates, strict=True):
            interval = [inputs[i], dict(offset=inputs[i+1]["offset"], data="")]
            text, status = command_interval(interval, raw, update)
            require(int(status[1]) == row["exit"] and text[:status.start(1)] == row["output"],
                    "repository update mismatch")
    run.require_index(output, report["arch"])
    return fields


def check_report(report, arch, image):
    expected = dict.fromkeys(run.APPS, "pass")
    require(set(report) == {*repository_fields(report), "arch", "image", "versions", "status", "enosys", "initial", "source",
                            "install", "index", "elf", "database", "install_disk", "reboot", "reboot_disk"}
            and report["arch"] == arch and report["image"] == image and report["status"] == "pass"
            and report["enosys"] == {"install": {}, "reboot": {}}
            and all(report[p] == expected for p in PHASES), "failed, retried or incomplete matrix")
    require(set(report["versions"]) == set(run.APPS)
            and all(re.fullmatch(r"[a-zA-Z0-9_.+-]+", v) for v in report["versions"].values()),
            "unexpected package set")
    for k in ("database", "source", "initial", "install_disk", "reboot_disk", "index"):
        require(re.fullmatch(HASH, report[k]), "invalid digest")


class Replay:
    """Supply only the next observed command to run.install/exercise.

    apk info -e legitimately occurs twice on installation. Bind each invocation
    to its own input, echo, output and tagged exit. The application matrix
    requires a clean first attempt. Other suites can explicitly replay index
    retries through the live runner's normal error classification.
    """
    def __init__(self, arch, raw, inputs, rows, *, replay_index_retries=False):
        self.arch, self.raw, self.inputs, self.rows = arch, raw, inputs, rows
        self.replay_index_retries = replay_index_retries
        self.pos = 0
        require(len(inputs) == len(rows) + 1 and inputs[-1]["data"] == "exit 0\n", "command count")
        text = clean(raw)
        tags = re.findall(rb"^(G_[0-9a-f]{10})=\d+$", text, re.M)
        require(len(tags) == len(set(tags)) == len(rows), "duplicate or missing exits")
        require(text.count(b"GLENDA:ENTRY\n") == text.count(b"GLENDA:ENVIRONMENT_REAPED") == 1
                and f"pid=1 kind=2 path=/lib/ld-musl-{arch}.so.1 ".encode() in text
                and not re.search(rb"GLENDA:(FAIL|DENIED|BLOCK_ERROR|FLUSH status=(?!0\n))", text)
                and not any(int(m[2]) < 1000 and int(m[5], 16) == 2**64-38 for m in TRACE.finditer(raw)),
                "guest failure or wrong architecture")
        end = clean_interval(raw, inputs[-1]["offset"])
        require(end.startswith(b"exit 0\n") and b"GLENDA:FLUSH status=0\n" in end
                and end.endswith(b"GLENDA:ENVIRONMENT_REAPED\n"), "incomplete shutdown")

    def command(self, guest, text, expected=None, timeout=90, status=0):
        i = self.pos
        require(guest is self and i < len(self.rows), "missing command")
        self.pos += 1
        boundary = dict(offset=self.inputs[i+1]["offset"], data="")
        interval, rc = command_interval([self.inputs[i], boundary], self.raw, text)
        row = self.rows[i]
        require(set(row) == {"command", "output", "exit"} and row["command"] == text
                and type(row["exit"]) is int and row["exit"] == int(rc[1])
                and row["output"] == interval[:rc.start(1)] and interval[rc.end():] == "\n/ # ",
                "command or exit mismatch")
        # The terminal wraps input at column 80. Strip only the observed
        # echo, not line breaks in the actual output used for assertions.
        echo = self.inputs[i]["data"].rstrip("\n")
        body = interval[:rc.start()]
        prefix = re.match(r"\n?".join(map(re.escape, echo)) + "\n", body)
        require(prefix, "serial echo does not match input")
        out = body[prefix.end():]
        if self.replay_index_retries and text == run.APK + "update" and status == 0 and row["exit"]:
            raise run.ApplicationFailure("recorded index update failure", row["exit"], out)
        require(row["exit"] == status, "command or exit mismatch")
        require(not re.search(r"error:|fatal:|warning:|retrying|TLS:|permission denied", out, re.I),
                "error in command output")
        if expected is not None:
            if text.endswith(" show HEAD:orders.json") or text.endswith("/probe net"):
                require(out.splitlines().count(expected) == 1, "wrong application result")
            else:
                require(out.strip() == expected, "wrong application result")
        if text.startswith("apk info -e "):
            require(out.strip() == ("" if status else text.split()[-1]), "package presence")
        if text.startswith(run.APK + "add "):
            name = re.escape(text.split()[-1])
            require(len(re.findall(r"Installing " + name + r" \([^)]+\)", out)) == 1, "install record")
        if text.startswith("apk verify "):
            require(re.fullmatch(r"/var/cache/apk/APKINDEX\.[a-f0-9]+\.tar\.gz: OK", out.strip()),
                    "wrong signature result")
        if text.startswith("sha256sum "):
            require(re.fullmatch(HASH + "  " + re.escape(text.split()[1]), out.strip()), "ambiguous digest")
        if text.endswith(" fsck --full"):
            require("Checking object directories: 100% (256/256), done." in out, "git fsck")
        return out

    def replay(self, first, report):
        repository_fields(report)
        observed = dict(versions={}, install={}, index=report["index"])
        with patch.object(run, "command", self.command):
            run.command(self, "uname -m", self.arch)
            run.command(self, "cat /etc/alpine-release", "3.25.1")
            run.command(self, "/usr/local/bin/probe net", "GLENDA:PROBE PASS net")
            if first:
                run.install(self, run.APPS, observed)
                require(observed["versions"] == report["versions"] and observed["index"] == report["index"],
                        "install evidence mismatch")
            run.command(self, "cat " + run.DATA, run.PAYLOAD)
            for app in run.APPS:
                run.exercise(self, app, first, observed)
            require(run.checksum(self, run.DB) == report["database"], "database changed")
            run.command(self, "sync")
        require(self.pos == len(self.rows), "extra command")


def boot(folder, arch, phase, image, manifest, report):
    directory = folder / phase
    launch, result = (load(directory / name) for name in ("launch.json", "result.json"))
    first = phase == "install"
    raw = (directory / "serial.log").read_bytes()
    cmd = launch["command"]
    require(cmd.count("-cpu") == 1 and cmd[cmd.index("-cpu")+1] ==
            {"aarch64": "cortex-a72", "riscv64": "rv64", "x86_64": "max", "loongarch64": "la464"}[arch], "wrong CPU")
    require(launch["arch"] == arch and launch["uefi"] == PLATFORMS[arch][1]
            and launch["image"] == report["image"] and launch["manifest"] == manifest
            and launch["layer"] == report["initial" if first else "install_disk"]
            and result["layer"] == report[phase + "_disk"] and result["returncode"] == 0
            and result["serial"] == sha256(raw).hexdigest()
            and (directory / "console.log").read_bytes() == clean(raw), "boot chain")
    drives = [cmd[i+1] for i, arg in enumerate(cmd) if arg == "-drive"]
    require(Path(cmd[0]).name == "qemu-system-" + arch and len(drives) == 4
            and drives[2] == f"if=none,format=raw,readonly=on,id=esp,file={image / 'glenda.img'}"
            and drives[3] == f"if=none,format=raw,id=root,file={folder / 'root.ext4'}"
            and all(cmd.count(k) == 1 and cmd[cmd.index(k)+1] == v for k, v in
                    [("-smp", "1"), ("-m", "2048"), ("-netdev", "user,id=net0")]), "wrong launch")
    check_fixture_fsck((directory / "fsck.log").read_bytes(), arch)
    rows = [json.loads(line, object_pairs_hook=unique)
            for line in (directory / "commands.jsonl").read_bytes().splitlines()]
    Replay(arch, raw, load(directory / "input.json"), rows).replay(first, report)
    return dict(commands=len(rows), serial_sha256=result["serial"], layer_sha256=result["layer"],
                retries=0, applications=list(run.APPS),
                evidence_sha256={name: digest(directory / name) for name in
                                 ("commands.jsonl", "input.json", "launch.json", "result.json", "fsck.log")})


def check_disk(disk, arch, report):
    require(digest(disk) == report["reboot_disk"], "wrong final disk")
    fsck = sp.run(["e2fsck", "-fn", disk], stdout=sp.PIPE, stderr=sp.STDOUT, check=True)
    check_fixture_fsck(fsck.stdout, arch)
    require(run.versions(disk, arch) == report["versions"]
            and sha256(run.inspect(disk, run.DB)).hexdigest() == report["database"]
            and run.inspect(disk, run.DATA) == PAYLOAD
            and bz2.decompress(run.inspect(disk, run.DATA + ".bz2")) == PAYLOAD, "persisted data")
    for app in ("curl", "wget"):
        require(sha256(run.inspect(disk, f"/root/{app}.tar.gz")).hexdigest() == report["index"],
                "persisted download")
    hashes = {}
    for app in run.APPS:
        path = "/usr/bin/" + ("sqlite3" if app == "sqlite" else app)
        binary = run.inspect(disk, path)
        require(binary.startswith(b"\x7fELF\x02\x01") and int.from_bytes(binary[18:20], "little") == MACHINES[arch]
                and f"/lib/ld-musl-{arch}.so.1".encode() in binary, "wrong dynamic ELF")
        hashes[path] = sha256(binary).hexdigest()
    require(hashes == report["elf"], "wrong installed ELF digest")
    return {Path(k).name: v for k, v in hashes.items()}


def check(root, arch, image, identity, manifest):
    folder = root / arch
    require({p.name for p in folder.iterdir() if p.is_dir()} == set(PHASES), "extra or missing phase")
    report = load(folder / "report.json")
    check_report(report, arch, identity)
    source = TARGET / "alpine" / arch
    initial = load(folder / "root.ext4.json")
    require(initial["arch"] == arch and initial["network"] == "N2"
            and initial["initial_sha256"] == report["initial"]
            and initial["source"] == report["source"] == digest(source / "system.ext4")
            == load(source / "system/manifest.json")["initial_sha256"]
            and not run.versions(source / "system.ext4", arch),
            "base or prepared volume mismatch")
    require(initial["files"] == {
        "/usr/local/bin/probe": dict(mode="0755", uid=0, gid=0, sha256=digest(source / "probe")),
        "/etc/resolv.conf": dict(mode="0644", uid=0, gid=0,
                                 sha256=sha256(b"nameserver 10.0.2.3\n").hexdigest())
    } and initial["volume"] == load(source / "system/manifest.json")["volume"], "wrong prepared inputs")
    check_fixture_fsck((folder / "root.ext4.fsck.log").read_bytes(), arch)
    boots = {p: boot(folder, arch, p, image, manifest, report) for p in PHASES}
    hashes = check_disk(folder / "root.ext4", arch, report)
    return dict(source_sha256=report["source"], initial_sha256=report["initial"],
                report_sha256=digest(folder / "report.json"), index_sha256=report["index"],
                preparation_sha256=digest(folder / "root.ext4.json"),
                database_sha256=report["database"], versions=report["versions"], elf_sha256=hashes,
                boots=boots, final_fsck=0, **repository_fields(report))


def summary(root, image, revision, loongarch64=False):
    arches = MACHINES if loongarch64 else ARCHES
    require(re.fullmatch("[a-f0-9]{40}", revision), "expected full revision")
    runner = sp.check_output(["git", "show", revision + ":tests/apps/run.py"], cwd=TARGET.parent)
    require(sha256(runner).hexdigest() == digest(Path(run.__file__)), "wrong command model revision")
    require({p.name for p in root.iterdir() if p.is_dir()} == set(arches), "unexpected architecture set")
    identity, manifest = digest(image / "glenda.img"), digest(image / "boot.index")
    results = {a: check(root.resolve(), a, image.resolve(), identity, manifest) for a in arches}
    layers = [h for row in results.values() for h in (row["source_sha256"], row["initial_sha256"],
              *(boot["layer_sha256"] for boot in row["boots"].values()))]
    serials = {b["serial_sha256"] for row in results.values() for b in row["boots"].values()}
    require(len(set(layers)) == 4*len(arches) and len(serials) == 2*len(arches), "duplicate evidence")
    return dict(status="pass", revision=revision, runner_sha256=sha256(runner).hexdigest(), image_sha256=identity,
                manifest_sha256=manifest, alpine="3.25.1", payload_sha256=sha256(PAYLOAD).hexdigest(),
                checks_per_boot=dict(jq_sum=11, jq_max="b", bzip2_roundtrip=True, sqlite_count_sum=[2, 11],
                                     sqlite_integrity="ok", curl_matches_signed_index=True,
                                     git_show_payload=True, git_fsck=0, wget_matches_signed_index=True,
                                     lua_sum=11), results=results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--loongarch64", action="store_true", help="require all four architectures")
    print(json.dumps(summary(**vars(parser.parse_args())), indent=2))
