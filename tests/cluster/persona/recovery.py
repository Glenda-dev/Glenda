"""Cut B before its first EL0 reply, then boot fresh Linux tasks on the three original member disks."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import run
from rxe import IsolatedRC


def require(valid, message):
    if not valid:
        raise RuntimeError(message)


def evidence(owner, worker, observer, boot_a, boot_b):
    held = re.findall(rb"GLENDA:LINUX held boot=(\d+) peerBoot=(\d+) op=(\d+) seq=1 reply=none", worker)
    withheld = re.findall(
        rb"GLENDA:LINUX unresolved boot=(\d+) peerBoot=(\d+) op=(\d+) seq=1 continuation=withheld", owner
    )
    require(len(held) == len(withheld) == 1, "missing or duplicated unresolved operation")
    peer, local, op = held[0]
    require(
        withheld[0] == (local, peer, op)
        and int(local) == boot_a
        and int(peer) == boot_b
        and int(op) > 0,
        "unmatched execution operation",
    )
    traps = re.findall(rb"GLENDA:REMOTE syscall tid=(\d+) seq=(\d+) nr=(\d+)", worker)
    require(
        len(traps) == 1
        and traps[0][1] == b"1"
        and worker.find(b"GLENDA:REMOTE syscall") < worker.find(b"GLENDA:LINUX held"),
        "not stopped at the first trap",
    )
    clone = re.findall(rb"GLENDA:(?:LINUX thread|REMOTE clone pid=1) tid=(\d+) epoch=(\d+)", owner)
    require(
        len(clone) == 1
        and clone[0][0] == traps[0][0]
        and re.findall(rb"GLENDA:LINUX executor epoch=(\d+)", worker) == [clone[0][1]],
        "wrong Linux owner",
    )
    require(b"GLENDA:TRACE t=" + traps[0][0] + b" " not in owner, "remote trap was settled by A")
    require(
        owner.count(b"GLENDA:LINUX bound peer=2") == 1
        and owner.count(b"GLENDA:NODE failure") == 1
        and owner.find(b"GLENDA:LINUX unresolved")
        < owner.find(b"GLENDA:NODE failure workload: Linux transfer: portal: admitted, outcome unknown")
        < owner.find(b"GLENDA:NATIVE EXIT status=1 "),
        "A did not stop on the outstanding request",
    )
    require(
        b"GLENDA:LINUX" not in observer and b"GLENDA:NODE completed id=3" in observer,
        "unexpected C role",
    )
    for bad in (
        b"GLENDA:FAIL",
        b"GLENDA:NODE completed",
        b"GLENDA:LINUX retired",
        b"REMOTE PASS",
        b"WEB PASS",
        b"native fault",
        b"fatal error:",
    ):
        require(bad not in owner + worker, "unexpected completion or unrelated fault")
    return dict(
        peer_boot=int(peer),
        boot=int(local),
        op=int(op),
        tid=int(traps[0][0]),
        nr=int(traps[0][2]),
        seq=1,
    )


def verify_reboot(report, log):
    first = [(report / f"fresh-{n}.log").read_bytes() for n in (1, 2, 3)]
    old, new = log["boots"]
    lost = evidence(*first, old["1"]["boot"], old["2"]["boot"])
    # Replay the actual serial records. Every mutation must invalidate the verdict.
    for index, original, altered in (
        (0, b"GLENDA:LINUX unresolved boot=", b"GLENDA:LINUX unresolved boot=9"),
        (0, b"continuation=withheld", b"continuation=released"),
        (0, b"outcome unknown", b"completed"),
        (0, b"GLENDA:NATIVE EXIT status=1", b"GLENDA:NATIVE EXIT status=0"),
        (1, b"GLENDA:REMOTE syscall tid=", b"GLENDA:REMOTE syscall tid=9"),
        (1, b" reply=none", b" reply=sent"),
        (2, b"GLENDA:NODE completed id=3", b"GLENDA:LINUX completed id=3"),
    ):
        changed = first.copy()
        changed[index] = first[index].replace(original, altered, 1)
        try:
            evidence(*changed, old["1"]["boot"], old["2"]["boot"])
        except RuntimeError:
            continue
        raise ValueError(f"accepted inconsistent evidence {original!r}")
    if any(log["loss"][k] != v for k, v in lost.items()) or any(
        log["loss"][key] is None for key in ("vm_status", "adapter_status")
    ):
        raise ValueError("loss report mismatch")
    epochs = []
    for phase in ("fresh", "recovered"):
        worker = (report / f"{phase}-2.log").read_bytes()
        phase_epochs = re.findall(rb"GLENDA:LINUX executor epoch=(\d+)", worker)
        require(len(phase_epochs) == 1 and int(phase_epochs[0]), "missing Linux epoch")
        epochs.append(int(phase_epochs[0]))
        require(log["rxe"][phase]["app"]["participants"] == [1, 2], "wrong application cohort")
    require(epochs[0] != epochs[1], "old Linux epoch resumed")
    for i in ("1", "2", "3"):
        if old[i]["boot"] >= new[i]["boot"] or old[i]["profile"] != new[i]["profile"]:
            raise ValueError("stale boot or profile change")
        before, after = log["control"][i], log["after_recovery"][i]
        if before["inode"] != after["inode"] or before["sha256"] == after["sha256"]:
            raise ValueError("persistent control store")
        for phase, group in (("fresh", old), ("recovered", new)):
            serial = (report / f"{phase}-{i}.log").read_bytes()
            expected = "false" if i == "3" else "true"
            require(
                f"GLENDA:FABRIC node={i} profile=2 RNIC=2097152 app={expected} deferred".encode()
                in serial,
                "unexpected window",
            )
            require(
                f"GLENDA:NODE configured id={i} ".encode() in serial
                and (b" fresh=true " if phase == "fresh" else b" fresh=false ") in serial,
                "wrong disk mode",
            )
            if f"GLENDA:NODE online id={i} boot={group[i]['boot']} ".encode() not in serial:
                raise ValueError("missing boot identity")
    if log["rxe"]["fresh"]["app"]["id"] == log["rxe"]["recovered"]["app"]["id"]:
        raise ValueError("stale window")
    return dict(
        loss=log["loss"],
        epochs=epochs,
        failed_console_sha256=[hashlib.sha256(x).hexdigest() for x in first],
        boots=[[g[i]["boot"] for i in ("1", "2", "3")] for g in log["boots"]],
    )


def loss(opts, scratch, rc, result):
    phase = "fresh"
    result["esp"][phase] = {}
    with run.Guests(opts, scratch, phase) as guests:
        for i in run.NODES:
            with (scratch / phase / f"esp-{i}.img").open("rb") as src:
                result["esp"][phase][i] = hashlib.file_digest(src, "sha256").hexdigest()
            guests.start(i, rc.deployment.qemu(i))
        online = guests.online()
        result["boots"].append(online)
        guests.wait_for(
            {
                i: [
                    f"GLENDA:VECTORS verified node={i} profile={opts.profile} count={4 + 8 * opts.profile}".encode()
                ]
                for i in run.NODES
            }
        )
        if opts.profile:
            rc.active()
        guests.wait_for(
            {
                1: [b"GLENDA:LINUX bound peer=2"],
                2: [b"GLENDA:LINUX held "],
                3: [b"GLENDA:NODE completed id=3"],
            }
        )
        rc.sample("held")
        before = time.monotonic_ns()
        vm, adapter = guests.live[2], rc.nic.vms[2]
        guests.stop(2)
        rc.nic.stop(2)
        require(vm.poll() is not None and adapter.poll() is not None, "B still running")
        deadline = time.monotonic() + opts.timeout
        while time.monotonic() < deadline:
            owner = guests.logs[1].read_bytes()
            if b"GLENDA:NATIVE EXIT" in owner or guests.live[1].poll() is not None:
                break
            guests.check(3)
            time.sleep(0.1)
        else:
            raise TimeoutError("no loss verdict on A")
        elapsed = time.monotonic_ns() - before
        rc.sample("after-loss")
        result["rxe"][phase] = rc.data
        receipts = evidence(
            owner, guests.logs[2].read_bytes(), guests.check(3), online[1]["boot"], online[2]["boot"]
        )
        result["loss"] = dict(
            receipts,
            kill_to_observed_ns=elapsed,
            vm_status=vm.returncode,
            adapter_status=adapter.returncode,
        )


def disks(scratch):
    state = {}
    for i in run.NODES:
        path = scratch / f"disk-{i}.raw"
        with path.open("rb") as disk:
            control = disk.read(32 * run.MIB)
        require(any(control[p : p + 4] == b"GND1" for p in (0, 4 * run.MIB)), "missing control store")
        state[i] = dict(inode=path.stat().st_ino, sha256=hashlib.sha256(control).hexdigest())
    return state


def exercise(opts):
    run.bridge()
    members = run.test_identities()
    report = dict(
        arch=opts.arch,
        workload=opts.workload,
        boots=[],
        esp={},
        rxe={},
        qemu=subprocess.check_output(["qemu-system-" + opts.arch, "--version"], text=True).splitlines()[
            0
        ],
    )
    with tempfile.TemporaryDirectory(prefix="glenda-persona-") as tmp:
        scratch = Path(tmp)
        run.volumes(scratch, opts)
        for phase in ("fresh", "recovered"):
            fresh = phase == "fresh"
            folder = scratch / phase
            folder.mkdir()
            with IsolatedRC(opts, folder) as rc:
                members[2]["HoldPersona"] = fresh
                if opts.web_root:
                    members[1]["LinuxKeepalive"] = True
                run.build(opts, members, folder, fresh, opts.profile, rc.deployment)
                if fresh:
                    loss(opts, scratch, rc, report)
                else:
                    require(disks(scratch) == report["control"], "member disks changed before reboot")
                    require(
                        rc.data["app"]["id"] != report["rxe"]["fresh"]["app"]["id"],
                        "shared grant reused",
                    )
                    run.run_phase(opts, scratch, report, phase, rc)
                    if opts.web_root:
                        require(report["persona"].get("reused"), "missing persistent HTTP probe")
            if fresh:
                report["control"] = disks(scratch)
                (opts.report / "loss.json").write_text(json.dumps(report, indent=2) + "\n")
            else:
                after = disks(scratch)
                for i in run.NODES:
                    require(
                        after[i]["inode"] == report["control"][i]["inode"]
                        and after[i]["sha256"] != report["control"][i]["sha256"],
                        "member store not advanced",
                    )
                report["after_recovery"] = after
        (opts.report / "membership.json").write_text(json.dumps(report, indent=2) + "\n")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("arch", choices=run.PLATFORMS)
    for name in ("glenda", "rxe", "root", "report"):
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument(
        "--web-root", type=Path, help="test the original Alpine Nginx worker instead of the thread probe"
    )
    p.add_argument("--linux-sendfile", action="store_true")
    p.add_argument(
        "--allow-isolated-rc", action="store_true", help="explicitly select isolated profile 1"
    )
    p.add_argument("--dev-slice", action="store_true")
    p.add_argument("--timeout", type=int, default=240)
    p.add_argument("--isolated", action="store_true", help=argparse.SUPPRESS)
    opts = p.parse_args()
    if opts.linux_sendfile and not opts.web_root:
        p.error("sendfile requires --web-root")
    if opts.timeout <= 0:
        p.error("positive timeout required")
    opts.glenda = opts.glenda.resolve(strict=True)
    opts.workload = "linux-nginx" if opts.web_root else "persona"
    opts.profile = int(opts.allow_isolated_rc)
    opts.transfer, opts.web = 1, 0
    opts.debug = opts.web_libc = False
    opts.cold_only = True  # build the Linux application in both boots
    os.umask(0o077)
    if not opts.isolated:
        subprocess.run(
            [
                "unshare",
                "--user",
                "--map-root-user",
                "--net",
                sys.executable,
                "-B",
                str(Path(__file__).resolve()),
                *sys.argv[1:],
                "--isolated",
            ],
            check=True,
        )
        return
    opts.report.mkdir(parents=True, exist_ok=False)
    exercise(opts)
    from persona.evidence import audit

    print(verify_reboot(opts.report, json.loads((opts.report / "membership.json").read_bytes())))
    print(audit(opts.report, "recovered", opts.web_root))


if __name__ == "__main__":
    main()
