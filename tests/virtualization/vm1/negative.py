"""VM1 admission, retirement and stale-completion checks outside the long series."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
HAL = ROOT / "tests/virtualization/hal"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("image", type=Path)
    p.add_argument("--glenda", required=True, type=Path)
    p.add_argument("--report", required=True, type=Path)
    args = p.parse_args()
    glenda = args.glenda.resolve(strict=True)
    image = args.image.resolve(strict=True)
    report = args.report.resolve()
    report.mkdir(parents=True, exist_ok=False)
    env = dict(os.environ, VM1_REBOOT="1", VM1_ROUNDS="2", GOPROXY="off")
    for key in ("GLENDA_VM_ICOUNT", "GLENDA_XNU"):
        env.pop(key, None)
    result = dict(image=hashlib.sha256(image.read_bytes()).hexdigest(), checks={})

    def run(name, command, *markers, reject=False):
        log = report / (name + ".log")
        with log.open("xb") as f:
            rc = subprocess.run(
                command, cwd=ROOT, env=env, stdout=f, stderr=subprocess.STDOUT
            ).returncode
        data = log.read_bytes()
        if (rc > 0 if reject else rc == 0) and all(m.encode() in data for m in markers):
            result["checks"][name] = dict(
                exit=rc, receipts=markers, sha256=hashlib.sha256(data).hexdigest()
            )
            print(name, "verified", flush=True)
        else:
            raise RuntimeError(f"expected receipts missing or unexpected status {rc} in {log}")

    with tempfile.TemporaryDirectory() as temp:
        scratch = Path(temp)
        root = scratch / "root"
        root.mkdir()
        for arch in ("x86_64", "riscv64", "loongarch64"):
            dest = scratch / arch
            run(
                arch,
                [
                    glenda,
                    "--offline",
                    "--config",
                    arch + "-uefi-base",
                    "image",
                    "--boot",
                    "vm1",
                    "--rootfs",
                    root,
                    "--image-dir",
                    dest,
                ],
                "VM1 and KHI require an AArch64 running machine",
                reject=True,
            )
            if dest.exists() and any(dest.iterdir()):
                raise RuntimeError("output after rejection")
        test = scratch / "core"
        run("build-core", ["rustc", "--edition", "2024", "--test", "kernel/core/src/lib.rs", "-o", test])
        run(
            "core",
            [test, "--test-threads=1"],
            "vm1_boot_authority_geometry_and_checked_entry ... ok",
            "vm1_feature_and_layout_checks ... ok",
            "mmio_width_sign_extension_and_ambiguous_pc ... ok",
            "lost_runner_is_recalled_and_exit_cannot_be_claimed ... ok",
            "stage2_loan_rejects_same_gpa_replacement_and_stale_release ... ok",
            "bell_exact_once_keeps_deadline_and_rechecks_revocation ... ok",
            "exclusive_spi_rejects_proxies_preserves_latch_and_waits_for_active ... ok",
        )
        run(
            "devices",
            ["go", "test", "-count=1", "-v", "./services/virtualization/chimera/..."],
            "PASS: TestConsoleIRQAndReset",
            "PASS: TestBlockReadWriteFlushAcrossPages",
            "PASS: TestStopWinsAndCleanupRequiresEvidence",
            "PASS: TestDeviceResetLateCompletionAndPhysicalRefusal",
            "PASS: TestBellEligibilityDoesNotSurviveQueueReset",
            "PASS: TestSlowBellDoesNotTruncateRejectedValue",
        )
        run(
            "race",
            ["bash", HAL / "race.sh"],
            "VM1_RACE PASS gpa=46000f00 pieces=256,992,992,992,864 join=1 prefix=256 stale=denied reads=2 live=0 status=IOERR used=257 reset=1 provider_exit=1 late_fill=denied",
        )
        init = scratch / "initramfs.cpio"
        run("initramfs", ["bash", Path(__file__).resolve().with_name("initramfs.sh"), init])
        run(
            "hardware",
            ["bash", HAL / "run.sh", image, init],
            "all_list_registers_active_keep_their_owners_and_leave_one_pending ... ok",
            "level_and_software_latch_are_independent_for_both_pending_aliases ... ok",
            "refused on cortex-a72: VM1 requires VHE and GICv3",
            "refused on neoverse-n1: VM1 stage 2 permission fault",
            "VM1 cycle 2/2 completed",
        )
    (report / "negative.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
