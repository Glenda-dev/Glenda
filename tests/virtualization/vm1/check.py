#!/usr/bin/env python3
"""Exercise VM1 through Glenda's actual UEFI loader, VHE host and LLGo monitor."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import signal
import struct
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "boot"))
from qemu_platform import firmware, kernel_args

PREFIX = b"\x1b]GV1"
SIZE = 16 << 20
PING = b"VM1PING!"
PONG = b"VM1PONG!"


class Peer:
    """Out-of-process sector store and point-to-point Ethernet endpoint."""
    def __init__(self, volume, short_read=False):
        self.short_read = short_read
        self.faults = 0
        self.volume = volume
        self.reply = b""
        self.tx = self.rx = self.flush = self.written = self.read = 0

    def handle(self, op, offset, length, payload):
        if length > 65536 or offset + length > SIZE:
            raise ValueError("bad transport length")
        if op == 3:
            if self.short_read and offset == SIZE // 2 and length == 512:
                self.faults += 1
                return b"", 0
            self.volume.seek(offset)
            data = self.volume.read(length)
            if len(data) != length:
                raise ValueError("short backing store read")
            self.read += len(data)
            return data, length
        if op == 4:
            self.volume.seek(offset)
            self.written += self.volume.write(payload)
        elif op == 5:
            self.volume.flush()
            os.fsync(self.volume.fileno())
            self.flush += 1
        elif op == 6:
            data, self.reply = self.reply, b""
            if len(data) > length:
                raise ValueError("packet truncated")
            self.rx += bool(data)
            return data, len(data)
        elif op == 7:
            if payload[12:14] == b"\x88\xb5":
                if (len(payload) != 64 or payload[:6] != bytes.fromhex("020000000001")
                        or payload[14:22] != PING
                        or payload[22:] != bytes(i ^ 0x5a for i in range(22, 64))):
                    raise ValueError("malformed ping")
                self.tx += 1
                self.reply = payload[6:12] + payload[:6] + payload[12:14] + PONG + payload[22:]
        else:
            raise ValueError(f"unknown device operation {op}")
        return b"", length


def interact(process, peer, log, timeout, reset):
    pending = bytearray()
    ready = 0
    output = bytearray()
    deadline = time.monotonic() + timeout
    with selectors.DefaultSelector() as sel:
        sel.register(process.stdout, selectors.EVENT_READ)
        while True:
            budget = deadline - time.monotonic()
            if budget <= 0 or not sel.select(budget):
                raise TimeoutError("VM1 boot timed out")
            data = os.read(process.stdout.fileno(), 65536)
            if not data:
                break
            pending.extend(data)
            while pending:
                i = pending.find(PREFIX)
                if i < 0:
                    i = len(pending)
                    for n in range(1, len(PREFIX)):
                        if pending.endswith(PREFIX[:n]):
                            i = len(pending) - n
                if i:
                    output.extend(pending[:i])
                    log.write(pending[:i])
                    log.flush()
                    del pending[:i]
                if output.count(b"VM1 console ready") > ready:
                    if ready > int(reset):
                        raise RuntimeError("unexpected guest reboot")
                    process.stdin.write(b"reset\n" if reset and not ready else b"glenda-echo\n")
                    process.stdin.flush()
                    ready += 1
                start = len(PREFIX) + 13
                if len(pending) < start:
                    break
                op, offset, length = struct.unpack_from("<BQI", pending, len(PREFIX))
                end = start + (length if op in (4, 7) else 0)
                if len(pending) < end:
                    break
                reply, size = peer.handle(op, offset, length, bytes(pending[start:end]))
                del pending[:end]
                process.stdin.write(struct.pack("<I", size) + reply)
                process.stdin.flush()
    if pending or process.wait(timeout=5) != 0:
        raise RuntimeError("unexpected emulator exit")
    return bytes(output)


def receipts(output, expected, links=False, samples=0):
    """Use the host's completed records, never a guest-reported tick count."""
    groups = re.findall(rb"^GLENDA:VM1 (profile|pause|pins|retired|Go) ([^\r\n]+)", output, re.M)
    if [kind for kind, _ in groups] != [b"profile", b"pause", b"pins", b"retired", b"Go"] * expected:
        raise RuntimeError("incomplete VM1 launch/pause/retirement sequence")
    proof = re.findall(
        rb"^GLENDA:LINKS root=(\d+) traps=(\d+) exits=(\d+) bells=(\d+) wakes=(\d+) "
        rb"lines=(\d+) retired=(\d+) stale=(\d+)\r?$", output, re.M)
    if len(proof) != (expected if links else 0) or output.count(b"GLENDA:LINKS ") != len(proof):
        raise RuntimeError("missing or unexpected VM1 link receipt")
    io = re.findall(rb"^VM1 IO (\d+) (\d+) (\d+)\r?$", output, re.M)
    if (len(io) != samples * expected or output.count(b"VM1 IO ") != len(io)
            or output.count(b"VM1 block EIO ok") != (expected if samples else 0)
            or b"VM1 sample failure" in output):
        raise RuntimeError("missing Linux I/O measurements")
    records = []
    for index in range(expected):
        values = {}
        for kind, fields in groups[index*5:index*5+5]:
            for item in fields.decode("ascii").split():
                key, value = item.split("=", 1)
                if kind == b"pause":
                    key = "pause_" + key
                elif kind == b"pins":
                    key = "pins_" + key
                if key in values:
                    raise RuntimeError("duplicate VM1 evidence field")
                values[key] = value if key == "dtb" else int(value)
        if (values["features"] & 0x809 != 0x809 or (links and not values["features"] & 0x1000)
                or values["host_mask"] != 1 or values["boot_cpus"] < 2
                or values["vcpus"] != 2 or values["leaves"] != 766
                or values["demand_creates"] not in (0,1)
                or values["pins_queues"] != 5 or values["pins_live"] != 0
                or values["pins_root"] != values["root"]
                or not 0 < values["pins_completed"] <= values["pins_posted"]
                or values["hz"] <= 0 or values["pause_charged"] != 0
                or values["pause_ticks"] * 10 < values["hz"]
                or not 0 < values["dtb_bytes"] <= 8192
                or not re.fullmatch(r"[0-9a-f]{64}", values["dtb"])):
            raise RuntimeError(f"invalid VM1 platform or clock {values}")
        if (min(values[k] for k in ("root", "entries", "wfi", "sgi", "off",
                                     "ticks0", "ticks1")) <= 0
                or values["on"] < 2 or not 0 <= values["wake"] <= values["wfi"]
                or not (int(proof[index][2]) if links else values["entries"]) == values["handoffs"] == values["resumes"]
                or values["suspended_scan"] != 1
                or not 0 <= values["budget_irq"] <= values["entries"]):
            raise RuntimeError(f"incomplete VM1 execution {values}")
        if "wait_0703" in values or "wait_retired" in values:
            if not (0 <= values["wait_retired"] < values["vcpus"]
                    and 0 < values["wait_0703"] <= values["wfi"]
                    and values["wait_0703"] == values["wake"] + values["wait_retired"]):
                raise RuntimeError(f"invalid WFI notification accounting {values}")
        if records and (values["root"] <= records[-1]["root"]
                        or values["dtb"] != records[-1]["dtb"]):
            raise RuntimeError("root reused or configuration changed across reset")
        if links:
            root, traps, exits, bells, wakes, lines, retired, stale = map(int, proof[index])
            if (root != values["root"] or traps != values["entries"] or traps != exits + bells
                    or exits == 0 or not 0 < wakes <= bells or lines == 0 or retired != 7 or stale != 7):
                raise RuntimeError(f"invalid VM1 link accounting {proof[index]!r}")
            values.update(link_traps=traps, link_exits=exits, link_bells=bells, link_wakes=wakes,
                          link_lines=lines, link_retired=retired, link_stale=stale)
        if samples:
            observations = []
            for n, row in enumerate(io[index * samples:(index + 1) * samples]):
                position, block, net = map(int, row)
                if position != n or min(block, net) <= 0:
                    raise RuntimeError("invalid I/O sample")
                observations.append([block, net])
            values["io_ns"] = observations
        records.append(values)
    return records


def build_identity(output, esp=None):
    if esp is None:
        found = re.search(rb"^QEMU aarch64 / UEFI / ([^\r\n]+)", output, re.M)
        if not found:
            raise RuntimeError("missing Glenda UEFI image location")
        esp = Path(os.fsdecode(found[1]))
    directory = esp.parent
    return {name: hashlib.sha256((directory / name).read_bytes()).hexdigest()
            for name in ("BOOTAA64.EFI", "kernel.fatelf", "m0000002.fat", "boot.index")}


def management(output, placement, slices, image_digest, reset=False, *, historical=False):
    mode, el = (1, 0) if placement == "user" else (2, 2)
    prefix = (f"GLENDA:MANAGER mode={mode} el={el} admin=0 denied=2 backend=1 "
              f"machine=183 cpus=2 devices=7 slices={slices} manager=").encode()
    proof = re.search(prefix + rb"([0-9a-f]{64}) image=([0-9a-f]{64})(?:\r?\n|$)", output)
    if not proof or output.count(b"GLENDA:MANAGER ") != 3 or proof[2].decode() != image_digest:
        raise RuntimeError("invalid VM1 management placement, rights or image")
    registration, grants = ("0520", 5) if mode == 1 else ("040A", 4)
    bindings = 1
    if historical:
        if b"GLENDA:EXECUTION transport=" in output or b"wait_0703=" in output:
            raise RuntimeError("current manager in historical series")
    else:
        bindings = 2
        grants += 1
        expected = 2 if reset else 1
        stw = b"GLENDA:VM1 STW roots=1 reachable=2 reclaimed=1 completed_during_stw=1 released=2 stale=1"
        if (output.count(stw) != expected or output.count(b"GLENDA:VM1 STW ") != expected
                or output.count(b" wait_0703=") != expected or output.count(b" wait_retired=") != expected
                or output.count(b"GLENDA:EXECUTION transport=0510 calls=0 closed=1") != 1):
            raise RuntimeError("missing worker retirement, WFI wait or execution closure")
    retired = (f"GLENDA:MODULE mode={mode} registration={registration} grants={grants} "
               "lifecycle=1,2,3,4,5 retired=1").encode()
    if output.count(b"GLENDA:MODULE ") != 1:
        raise RuntimeError("invalid VM1 management module count")
    offset = 0
    for marker in (b"Glenda UEFI: GMI1 Chimera approved",
                   f"GLENDA:APPROVED GMI1 Chimera modules=4 instances=4 bindings={bindings}".encode(),
                   b"GLENDA:RESIDENT execution=online memory=online allocation=ok stale=denied",
                   b"GLENDA:VIEW partition=1 version=1 resources=7 stale=denied transport=0510",
                   proof[0], b"GLENDA:CHIMERA mode=Vm1", b"GLENDA:MANAGER running state_seq=3",
                   b"VM1 Linux /init", b"VM1 poweroff", b"GLENDA:VIEW closed=1 retired=1", retired,
                   b"GLENDA:MANAGER stopped state_seq=5 calls=9 mappings=0",
                   b"GLENDA:CHIMERA retired"):
        pos = output.find(marker, offset)
        count = 2 if reset and marker in (b"VM1 Linux /init", b"GLENDA:CHIMERA mode=Vm1") else 1
        if pos < 0 or output.count(marker) != count:
            raise RuntimeError(f"missing or late VM1 management event {marker!r}")
        offset = pos + len(marker)
    return dict(placement=placement, manager_el=el, manager_sha256=proof[1].decode(),
                slices=slices, admin=False, registration=registration, grants=grants,
                index="GMI1", view_transport="0510")


def run_once(command, volume, log, timeout, second, reset, placement, slices, image_digest, esp=None, links=False, samples=0):
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, start_new_session=True)
    peer = Peer(volume, bool(samples))
    try:
        with log.open("wb") as stream:
            output = interact(process, peer, stream, timeout, reset)
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
    markers = [b"retaining EL2", b"GLENDA:SERVICE chimera", b"GLENDA:CHIMERA mode=Vm1",
               b"VM1 Linux /init", b"VM1 SMP migrated 0-1-0", b"VM1 hotplug off-on ok", b"VM1 block flush ok",
               b"VM1 net peer ok", b"VM1 echo glenda-echo", b"VM1 poweroff",
               b"GLENDA:STOPPED Vm1"]
    if reset:
        markers += [b"VM1 reboot", b"GLENDA:VM1 system reset 1"]
        for marker in (b"VM1 Linux /init", b"VM1 SMP migrated 0-1-0", b"VM1 hotplug off-on ok",
                       b"VM1 block flush ok", b"VM1 net peer ok"):
            if output.count(marker) != 2:
                raise RuntimeError(f"invalid reset sequence for {marker!r} in {log}")
        if output.find(b"GLENDA:VM1 system reset 1") > output.rfind(b"VM1 Linux /init"):
            raise RuntimeError("second boot did not follow reset")
    if second or reset:
        markers.append(b"VM1 block persisted")
    for marker in markers:
        if marker not in output:
            raise RuntimeError(f"missing {marker!r} in {log}")
    if any(m in output for m in [b"GLENDA:FAIL", b"Kernel panic", b"KHI fixture", b"linux-persona"]):
        raise RuntimeError("mixed or failed VM1 run")
    if min(peer.tx, peer.rx, peer.flush, peer.written, peer.read) < 1 + int(reset):
        raise RuntimeError("missing peer evidence")
    if samples:
        if peer.faults != 1 + int(reset):
            raise RuntimeError("unexpected block error count")
        count = (samples + 1) * (1 + int(reset))
        if min(peer.tx, peer.rx, peer.flush, peer.written // 512, peer.read // 512) < count:
            raise RuntimeError("missing sample traffic at peer")
    manager = management(output, placement, slices, image_digest, reset)
    return dict(manager=manager, faults=peer.faults, tx=peer.tx, rx=peer.rx, flush=peer.flush, read=peer.read,
                written=peer.written, runs=receipts(output, 1 + int(reset), links, samples),
                host=build_identity(output, esp), log_sha256=hashlib.sha256(output).hexdigest())


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("image", type=Path, help="uncompressed ARM64 Linux Image")
    ap.add_argument("--report", type=Path, required=True)
    ap.add_argument("--reset", action="store_true", help="reset Linux once within each host boot")
    ap.add_argument("--rounds", type=int, default=2)
    ap.add_argument("--timeout", type=int, default=180)
    ap.add_argument("--glenda", type=Path)
    ap.add_argument("--offline", action="store_true")
    ap.add_argument("--samples", type=int, default=0,
                    help="optional Linux direct disk and packet samples per boot (1..1000)")
    ap.add_argument("--links", action="store_true",
                    help="require VM1 notification links and verify all seven bindings per guest")
    ap.add_argument("--release", action="store_true")
    ap.add_argument("--dev-slice", action="store_true")
    ap.add_argument("--placement", choices=("kernel", "user"), default="kernel")
    ap.add_argument("--build-once", action="store_true",
                    help="build one immutable ESP and start a new emulator and variable store per round")
    ap.add_argument("--icount", action="store_true",
                    help="functional checks only, single TCG thread, instruction-counted clock")
    args = ap.parse_args()
    os.environ.pop("GLENDA_VM_ICOUNT", None)
    if args.icount:
        os.environ["GLENDA_VM_ICOUNT"] = "1"
    if not 0 <= args.samples <= 1000:
        ap.error("sample count must be between zero and 1000")
    if args.rounds < 1 or args.timeout <= 0:
        ap.error("positive rounds and timeout required")
    args.report.mkdir(parents=True, exist_ok=True)
    command = [str(args.glenda.resolve())] if args.glenda else ["cargo", "xtask"]
    if args.offline:
        command.append("--offline")
    command += ["--config", "aarch64-uefi-base", "image" if args.build_once else "run", "--boot", "vm1"]
    if not args.build_once:
        command.append("-v")
    if args.release:
        command.append("--release")
    if args.dev_slice:
        command.append("--dev-slice")
    with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory() as image_dir:
        root = Path(tmp)
        (root / "etc/glenda").mkdir(parents=True)
        (root / "etc/glenda/chimera.mode").write_text(args.placement + "\n")
        if args.links:
            (root / "etc/glenda/chimera.links").write_bytes(b"vm1-v1")
        kernel = args.image.read_bytes()
        (root / "Image").write_bytes(kernel)
        (root / "io.transport").write_bytes(b"serial-v1\n")
        init = root / "initramfs.cpio"
        init_args = [str(args.samples)] if args.samples else []
        subprocess.run([Path(__file__).with_name("initramfs.sh").resolve(), init, *init_args], check=True)
        version = subprocess.check_output(["qemu-system-aarch64", "--version"], text=True)
        results = {"qemu": version.splitlines()[0],
                   "reference_config": hashlib.sha256(Path(__file__).with_name("linux-6.18.config").read_bytes()).hexdigest(),
                   "image": hashlib.sha256(kernel).hexdigest(),
                   "initramfs": hashlib.sha256(init.read_bytes()).hexdigest(),
                   "accelerator": "TCG", "release": args.release, "links": args.links,
                   "samples": args.samples,
                   "clock": "icount-shift1-single" if args.icount else "normal", "reset": args.reset, "cpu": "neoverse-n1", "boots": []}
        command += ["--rootfs", str(root)]
        esp = None
        if args.build_once:
            command += ["--image-dir", image_dir]
            build = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            (args.report / "build.log").write_bytes(build.stdout)
            build.check_returncode()
            esp = Path(os.fsdecode(build.stdout.splitlines()[-1])).resolve(strict=True)
            with esp.open("rb") as source:
                results["esp_sha256"] = hashlib.file_digest(source, "sha256").hexdigest()
        with (args.report / "scratch.raw").open("w+b") as volume:
            volume.truncate(SIZE)
            for n in range(args.rounds):
                with tempfile.TemporaryDirectory() as variables:
                    boot = command if esp is None else (
                        firmware("aarch64", esp, Path(variables), 4, vhe=True)
                        + kernel_args(verbose=True))
                    if esp and args.icount:
                        boot += ["-accel", "tcg,thread=single", "-icount", "shift=1,align=off,sleep=off"]
                    evidence = run_once(boot, volume, args.report / f"boot-{n}.log",
                                        args.timeout, n > 0, args.reset, args.placement,
                                        1 if args.dev_slice else 4, results["image"], esp, args.links, args.samples)
                if args.icount and not esp and b"VM functional clock=icount shift=1 tcg=single" not in (args.report / f"boot-{n}.log").read_bytes():
                    raise RuntimeError("missing icount acknowledgement")
                if n and evidence["manager"] != results["boots"][0]["manager"]:
                    raise RuntimeError("manager changed during the series")
                if esp and n and evidence["host"] != results["boots"][0]["host"]:
                    raise RuntimeError("host changed during the series")
                if n and evidence["runs"][0]["dtb"] != results["boots"][0]["runs"][0]["dtb"]:
                    raise RuntimeError("DTB changed during the series")
                print(f"VM1 {n+1}/{args.rounds} boots={len(evidence['runs'])} "
                      f"tx={evidence['tx']} rx={evidence['rx']} flush={evidence['flush']} "
                      f"log={evidence['log_sha256']}", flush=True)
                results["boots"].append(evidence)
                volume.seek(0)
                results["volume"] = hashlib.file_digest(volume, "sha256").hexdigest()
                (args.report / "vm1.json").write_text(json.dumps(results, indent=2) + "\n")
        if esp:
            with esp.open("rb") as source:
                if results["esp_sha256"] != hashlib.file_digest(source, "sha256").hexdigest():
                    raise RuntimeError("ESP changed during the series")


if __name__ == "__main__":
    main()
