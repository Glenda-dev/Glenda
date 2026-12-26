#!/usr/bin/env python3
"""Cross-check private OpenSSH and ABI runs and export only public fields."""
import argparse
import hashlib
import json
from pathlib import Path
import re

from openssh import (ARCHES, AUTH_CONFIG, AUTH_PATH, AUTH_VERSION, KINDS, SSHD,
                     auth_check, check_events, digest, require)
from apps.app_summary import repository_evidence


def read(path):
    return json.loads(path.read_text())


def auth_evidence(out, session, arch, pin):
    path = out / "auth-exec.json"
    if pin is None:
        require("custom_auth_sha256" not in session and not path.exists()
                and all("auth_exec" not in c for c in session["connections"]), "unexpected custom auth")
        return {}
    require(arch == "loongarch64" and session["custom_auth_sha256"] == pin
            and session["version"] == AUTH_VERSION, "wrong sshd-auth version or digest")
    command, lines = auth_check(pin)
    calls = [json.loads(row) for row in (out / "commands.jsonl").read_text().splitlines()]
    check, = [c for c in calls if c["command"] == command]
    require(check["exit"] == 0 and all(check["output"].splitlines().count(line) == 1 for line in lines),
            "wrong guest sshd-auth digests")
    connections = session["connections"]
    offsets = [c["auth_exec"] for c in connections]
    require(read(path) == dict(path=AUTH_PATH, offsets=offsets)
            and len(offsets) == len(KINDS) and len(set(offsets)) == len(KINDS)
            and all(type(c["auth_exec"]) is int and c["start"] <= c["auth_exec"] < c["end"]
                    for c in connections), "wrong sshd-auth execution records")
    return dict(custom_auth_sha256=pin, custom_auth_path=AUTH_PATH)


def verify(base, arch, image, auth_pin=None):
    out = base / "openssh" / arch
    abi = base / "abi" / arch
    session, probe = (read(p / "report.json") for p in (out, abi))
    for item in (session, probe):
        require(item["arch"] == arch and item["image"] == image and item["status"] == "pass",
                "wrong run identity or failure")
    require(all(re.fullmatch("[0-9a-f]{64}", probe[k])
                for k in ("events", "accounting", "execveat", "chroot", "seccomp", "rights")),
            "incomplete ABI run")
    commands = [json.loads(line) for line in (abi / "boot/commands.jsonl").read_text().splitlines()]
    require(any(c["command"] == "/rights" and c["exit"] == 0 and
                "SCM_RIGHTS stream peek cleanup passed" in c["output"] for c in commands),
            "no successful descriptor test")
    require(session["server"] == "openssh" and session["bind"] == "127.0.0.1"
            and session["config"] == hashlib.sha256((AUTH_CONFIG if auth_pin else SSHD).encode()).hexdigest()
            and read(out / "launch.json")["image"] == image
            and session["bytes"] == 1024 and session["enosys"] == []
            and session["authorization_removed"] and session["temporary_files_removed"]
            and session["fsck"] == 0 and re.fullmatch(r"[0-9._a-z-]+", session["version"]),
            "unexpected server, transfer, syscall or cleanup result")
    origin = repository_evidence(session, out)
    origin.update(auth_evidence(out, session, arch, auth_pin))
    trace = {}
    with (out / "syscalls.tsv").open() as f:
        next(f)
        for line in f:
            pos, slot, op, result = line.split()
            trace[int(pos)] = (int(slot), int(op), int(result, 16))
    root, prctl, send, recv = (161, 157, 46, 47) if arch == "x86_64" else (51, 167, 211, 212)
    expected = dict(chroot=root, PR_SET_NO_NEW_PRIVS=prctl, PR_SET_SECCOMP_FILTER=prctl,
                    sendmsg=send, recvmsg=recv)
    logins = {}
    end = 0
    for kind, code, conn in zip(KINDS, (0, 37, 12, 23), session["connections"], strict=True):
        rows = conn["events"]
        require(rows == read(out / (kind + ".json")) and conn["kind"] == kind
                and conn["exit"] == code and end <= conn["start"], "invalid session")
        end = conn["end"]
        last = conn["start"] - 1
        for e in rows:
            pos = conn["start"] + e["offset"]
            require(last < pos < end and expected[e["name"]] == e["op"]
                    and trace[pos] == (e["slot"], e["op"], e["result"] % 2**64),
                    "event outside session or trace mismatch")
            last = pos
        check_events(rows, kind == "pty")
        login = logins[kind] = dict(exit=code, chroot=0, no_new_privs=0, seccomp_filter=0)
        if kind == "pty":
            require(re.fullmatch(r"/dev/pts/[0-9]+", conn["device"]) and conn["terminal_value"] == 42,
                    "unexpected terminal")
            login.update(device=conn["device"], terminal_value=42)
            for name in ("sendmsg", "recvmsg"):
                login[name + "_one_byte"] = sum(e["name"] == name and e["result"] == 1 for e in rows)
    return dict(**origin, openssh=session["version"], logins=logins, bytes=1024, enosys=[], fsck=0,
                authorization_removed=True, temporary_files_removed=True, rights="pass",
                abi_report_sha256=digest(abi / "report.json"), ssh_report_sha256=digest(out / "report.json"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--loongarch64", action="store_true", help="require all four architectures")
    parser.add_argument("--loongarch64-auth-sha256", help="require this custom LoongArch64 sshd-auth")
    args = parser.parse_args()
    if args.loongarch64_auth_sha256 is not None and not args.loongarch64:
        parser.error("--loongarch64-auth-sha256 requires --loongarch64")
    arches = (*ARCHES, "loongarch64") if args.loongarch64 else ARCHES
    require(re.fullmatch("[0-9a-f]{40}", args.revision), "expected full image source revision")
    sha = digest(args.image / "glenda.img")
    print(json.dumps(dict(image_revision=args.revision, image_sha256=sha,
                          runs={a: verify(args.base, a, sha, args.loongarch64_auth_sha256
                                          if a == "loongarch64" else None) for a in arches}), indent=2))
