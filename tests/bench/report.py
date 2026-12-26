#!/usr/bin/env python3
"""Replay an A/B directory against a trusted public Alpine audit summary.

The caller supplies the trusted audit result. This checks consistency with
that result, without authenticating the audit or the host measurements anew.
"""

import argparse
import hashlib
import json
from pathlib import Path
import re

import compare
from console import PLATFORMS, digest, require


def unique_object(pairs):
    data = dict(pairs)
    require(len(data) == len(pairs), "duplicate JSON key")
    return data


def canonical(data):
    return json.dumps(data, sort_keys=True, allow_nan=False)


def checked_file(base, path):
    require(path.resolve() == path and path.is_relative_to(base) and path.is_file(),
            f"missing or redirected evidence: {path}")
    return path


def replay_arch(base, arch, repetitions, recorded, accepted, offsets=False, fragmented=False):
    boots = recorded["boots"]
    require(len(boots) == 2 * repetitions, f"{arch}: wrong boot count")
    order = []
    for i, boot in enumerate(boots):
        # AB, BA, AB, ... generated independently of the supplied paths.
        side = compare.SIDES[(i // 2 + i % 2) % 2]
        relative = Path(arch) / str(i // 2 + 1) / side
        require(boot["side"] == side and boot["path"] == str(relative),
                f"{arch}: wrong boot order or path")
        path = base / relative
        for name in (*compare.FILES, "bench"):
            checked_file(base, path / name)
        order.append((side, path))

    replay = compare.summarize(arch, order, base, offsets, fragmented)
    for boot in replay["boots"]:
        boot["enosys"] = {str(k): v for k, v in boot["enosys"].items()}
    require(canonical(replay) == canonical(recorded),
            f"{arch}: comparison does not match replay")
    identity = replay["identity"]
    require(identity["fixture_sha256"] == accepted["root"], f"{arch}: wrong Alpine fixture")
    binary = checked_file(base, base / f"bench-{arch}")
    require(identity["binary_sha256"] == digest(binary), f"{arch}: wrong compiled workload")

    command = identity.pop("command")
    cpu = {"riscv64":"rv64", "aarch64":"cortex-a72",
           "x86_64":"host" if "KVM" in identity["backend"] else "max"}[arch]
    require(command.count("-cpu") == 1 and command[command.index("-cpu") + 1] == cpu
            and identity["uefi"] == PLATFORMS[arch][1], f"{arch}: unexpected CPU or UEFI")
    identity["cpu"] = cpu
    # Drop host-specific packaging/build strings from QEMU's version line.
    version = identity["qemu"].split()[3]
    require(re.fullmatch(r"[0-9]+(?:\.[0-9]+)*", version), f"{arch}: invalid QEMU version")
    identity["qemu"] = f"QEMU emulator version {version}"

    public = []
    for (side, path), boot in zip(order, replay["boots"]):
        require(side == "before" or boot["checkpoints"] is not None,
                f"{arch}: missing candidate checkpoint counters")
        raw = (path / "bench.json").read_bytes()
        require(hashlib.sha256(raw).hexdigest() == boot["sha256"]["bench.json"],
                f"{arch}: changed measurements")
        idle = json.loads(raw, object_pairs_hook=unique_object)["idle"]
        require(all(type(idle[key]) is int for key in ("cpu_ticks", "clk_tck", "wall_ns"))
                and type(idle["host_core_percent"]) in (float, int), f"{arch}: invalid idle data")
        public.append(dict(side=side, serial_sha256=boot["sha256"]["run/serial.log"],
                           enosys=boot["enosys"],
                           checkpoints=boot["checkpoints"],
                           idle={k: idle[k] for k in ("cpu_ticks", "clk_tck", "wall_ns",
                                                     "host_core_percent")}))
    replay["boots"] = public
    return replay.pop("image_sha256"), replay


def report(base, main_public, expected=None):
    base = base.resolve(strict=True)
    source = main_public.read_bytes()
    anchor = hashlib.sha256(source).hexdigest()
    require(expected is None or anchor == expected, "wrong Alpine public summary")
    main = json.loads(source, object_pairs_hook=unique_object)
    require(main["status"] == "pass" and main["boot_count"] == 21 * len(main["results"])
            and main["offline_signature_recheck"] is True
            and set(main["results"]) in (set(compare.ARCHES), set(compare.SUPPORTED)), "expected verified Alpine audit")
    for field in ("worktree_sha256", "acceptance_sha256", "image"):
        require(re.fullmatch("[0-9a-f]{64}", main[field]), f"invalid audit {field}")

    raw = checked_file(base, base / "comparison.json").read_bytes()
    data = json.loads(raw, object_pairs_hook=unique_object)
    n = data["repetitions"]
    require(set(data) == {"arches", "repetitions"} and type(n) is int and n > 0
            and set(data["arches"]) == set(main["results"]), "invalid comparison layout")
    arches = {}
    images = None
    # Select one suite for the whole report. Replay checks its exact cases,
    # trial counts and checkpoints against the serial output of every boot.
    names = set(data["arches"]["aarch64"]["workloads"])
    offsets = names == compare.guest.OFFSETS.keys()
    fragmented = names == compare.guest.FRAGMENTED.keys()
    for arch in sorted(main["results"]):
        pair, arches[arch] = replay_arch(base, arch, n, data["arches"][arch],
                                         main["results"][arch], offsets, fragmented)
        require(pair["before"] != pair["after"] == main["image"]
                and (images is None or images == pair), f"{arch}: inconsistent images")
        images = pair
    return dict(boot_count=2 * n * len(arches), samples_per_workload_per_boot=5,
                repetitions=n, image_sha256=images, worktree_sha256=main["worktree_sha256"],
                public_sha256=anchor,
                comparison_sha256=hashlib.sha256(raw).hexdigest(),
                acceptance_sha256=main["acceptance_sha256"], arches=arches)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("comparison_dir", type=Path)
    parser.add_argument("main_public", type=Path)
    parser.add_argument("--sha256", help="trusted SHA-256 of audited Alpine public JSON")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args(argv)
    try:
        base = args.comparison_dir.resolve(strict=True)
        if args.output:
            require(not args.output.resolve().is_relative_to(base), "output inside evidence")
        text = json.dumps(report(base, args.main_public, args.sha256), indent=2, allow_nan=False)
        if args.output:
            with args.output.open("x") as stream:
                print(text, file=stream)
        else:
            print(text)
    except (OSError, RuntimeError, ValueError, TypeError, LookupError, ArithmeticError) as error:
        # Raw parser diagnostics may contain private paths or serial output.
        parser.error(f"cannot verify or publish comparison ({type(error).__name__})")


if __name__ == "__main__":
    main()
