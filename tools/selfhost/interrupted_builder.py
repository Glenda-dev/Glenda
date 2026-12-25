"""Reclaim only a builder's own one-time SSH authorization after VM loss."""
from pathlib import Path
import json
import os
import re

from console import command_interval, digest, require

PUBLIC = r"ssh-ed25519 [A-Za-z0-9+/]{68} trial"
CREATE = "mkdir -m 700 /root/.ssh"


def stopped(directory, launch, result):
    """Check the historical text records only. Never open the recorded disk path."""
    checks = directory/"stopped.fsck"
    sums = directory/"stopped.sha256"
    require(all(not p.is_symlink() and p.is_file() for p in (checks, sums)),
            "missing stopped volume evidence")
    entry = re.fullmatch(rb"([0-9a-f]{64})  (/[^\s,\x00]+)\n", sums.read_bytes())
    args = launch["command"]
    require(entry and entry[1].decode() == result["layer"]
            and [(flag, a) for flag, a in zip(args, args[1:]) if "id=root," in a]
            == [("-drive", "if=none,format=raw,id=root,file=" + os.fsdecode(entry[2]))],
            "stopped volume identity")
    lines = checks.read_bytes().splitlines()
    require(len(lines) == 7 and re.fullmatch(rb"e2fsck [0-9.]+ \([^)]+\)", lines[0])
            and lines[1:6] == [b"Pass 1: Checking inodes, blocks, and sizes",
                               b"Pass 2: Checking directory structure",
                               b"Pass 3: Checking directory connectivity",
                               b"Pass 4: Checking reference counts",
                               b"Pass 5: Checking group summary information"]
            and re.fullmatch(rb"[^:]+: \d+/\d+ files \(\d+\.\d+% non-contiguous\), \d+/\d+ blocks",
                             lines[-1]), "incomplete stopped volume check")
    return digest(checks)


def credential(previous: Path) -> str:
    """Bind a strict public-key record to successful commands in the old VM."""
    boot = previous / "builder"
    result = json.loads((boot / "result.json").read_bytes())
    raw = (boot / "serial.log").read_bytes()
    require(result["returncode"] == -9 and digest(boot / "serial.log") == result["serial"],
            "expected an interrupted builder with an intact serial log")
    inputs = json.loads((boot / "input.json").read_bytes())
    auth = "/root/.ssh/authorized_keys"
    entries = [(idx, row["data"]) for idx, row in enumerate(inputs) if auth in row["data"]]
    require(len(entries) == 1, "missing or ambiguous builder authorization")
    idx, data = entries[0]
    match = re.match(f"echo '({PUBLIC})' >{re.escape(auth)};", data)
    require(match and idx > 0 and inputs[idx-1]["data"].startswith(CREATE+";"),
            "not a temporary builder authorization")
    public = match[1]
    for cmd in (CREATE, f"echo '{public}' >{auth}"):
        _, status = command_interval(inputs, raw, cmd)
        require(status[1] == "0", "previous authorization did not finish")
    return public


def cleanup(public: str) -> str:
    require(re.fullmatch(PUBLIC, public), "invalid temporary public key")
    return ("test ! -L /root/.ssh && (cd -P /root/.ssh && "
            "test \"$(ls -A)\" = authorized_keys && "
            "test ! -L authorized_keys && test -f authorized_keys && "
            "test \"$(stat -c %h authorized_keys)\" = 1 && "
            f"echo '{public}' | cmp -s - authorized_keys && rm authorized_keys) "
            "&& rmdir /root/.ssh && sync")


def prepare(previous: Path, disk: Path, report: dict) -> str:
    """Only an explicit same-volume resume can opt into the recovery path."""
    old = json.loads((previous / "report.json").read_bytes())
    result = json.loads((previous / "builder/result.json").read_bytes())
    require(report["resume"] and old["status"] == "failed" and old["build_exit"] == 255
            and all(report[k] == old[k] for k in ("arch", "workload", "remote", "commit"))
            and digest(previous / "build.log") == old["build_log_sha256"]
            and digest(previous / "git.log") == old["git_log_sha256"],
            "interrupted builder identity mismatch")
    require(all(report.get(k) == old.get(k) for k in ("input_manifest_sha256", "input_files")),
            "interrupted dependency identity mismatch")
    stopped(previous, json.loads((previous / "builder/launch.json").read_bytes()), result)
    public = credential(previous)
    require(digest(disk) == result["layer"], "different work volume after interruption")
    report["recovered_from"] = digest(previous / "report.json")
    return cleanup(public)
