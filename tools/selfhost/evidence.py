#!/usr/bin/env python3
"""Replay private Glenda builder and reboot records into a path-free summary.

Run on the original trusted host. A locally generated report digest is useful
for reproduction and integrity checks. It is not a remote attestation.
"""
import argparse
import configparser
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
import rebuild
from rebuild import alpine, digest, linux, linux_product, require, verify_inputs
from console import command_interval

HEX = re.compile(r"[0-9a-f]{64}")
ARCHES = frozenset(alpine.SUPPORTED)


def hashed(path, expected):
    require(HEX.fullmatch(expected) and digest(path) == expected, f"changed {path.name}")
    return expected


def fsck(path):
    data = path.read_bytes()
    require(all(b"Pass %d:" % n in data for n in range(1, 6))
            and b" files (" in data and b" blocks" in data
            and b"WARNING" not in data and b"UNEXPECTED" not in data,
            "incomplete volume check")
    return digest(path)


def invocation(inputs, serial, command):
    text, status = command_interval(inputs, serial, command)
    require(status[1] == "0", "failed recorded command")
    return text[:status.start()].splitlines()


def package_log(lines):
    require(any(line.startswith("OK:") for line in lines)
            and not any("ERROR:" in line for line in lines), "missing or failed apk results")
    installed = {}
    for line in lines:
        match = re.fullmatch(r"\(\s*\d+/\d+\) Installing ([-a-zA-Z0-9._+]+) \(([-a-zA-Z0-9._+]+)\)", line)
        if match:
            require(match[1] not in installed, "duplicate apk package")
            installed[match[1]] = match[2]
    return installed


def extra_packages(path):
    """The first ARM builder installed the missing GenFw headers over SSH."""
    lines = path.read_text().splitlines()
    installed = package_log(lines)
    steps = [tuple(map(int, m.groups())) for line in lines
             if (m := re.match(r"\(\s*(\d+)/(\d+)\) Installing ", line))]
    require(steps == [(i+1, len(installed)) for i in range(len(installed))],
            "incomplete apk supplement")
    require("util-linux-dev" in installed and
            lines[-1] == "/usr/lib/libuuid.so is owned by util-linux-dev-" + installed["util-linux-dev"],
            "unconfirmed GenFw build dependency")
    return dict(sha256=digest(path), installed=installed)


def boot(directory, arch, product=None):
    launch = alpine.read(directory/"launch.json")
    result = alpine.read(directory/"result.json")
    args = launch["command"]
    require(arch in ARCHES and launch["arch"] == arch
            and launch["uefi"] == alpine.media.PLATFORMS[arch][1]
            and Path(args[0]).name == f"qemu-system-{arch}"
            and not set(args) & {"-kernel", "-initrd", "-append"}
            and any("if=pflash" in a for a in args), "unexpected QEMU launch")
    require(result["returncode"] == 0 and HEX.fullmatch(result["layer"])
            and HEX.fullmatch(launch["layer"]), "incomplete guest exit")
    hashed(directory/"serial.log", result["serial"])
    serial = (directory/"serial.log").read_bytes()
    require(b"GLENDA:FLUSH status=0" in serial and b"GLENDA:FAIL" not in serial
            and b"GLENDA:ENVIRONMENT_REAPED" in serial, "incomplete Glenda shutdown")
    if product is not None:
        require(launch["image"] == product["image"] and launch["manifest"] == product["manifest"],
                "wrong boot product")
        alpine.verify_services(serial, product)
    return launch, result, alpine.read(directory/"input.json"), serial


def history(directory, previous, final, product=None):
    """Keep failures and subsequent attempts linked by the whole-volume digest."""
    rec = alpine.read(directory/"report.json")
    arch = rec["arch"]
    require(rec["remote"] == rebuild.REMOTE and re.fullmatch("[0-9a-f]{40}", rec["commit"])
            and rec["workload"] in ("linux", "glenda") and arch in ARCHES,
            "unsupported builder or source")
    require(rec["resume"] is bool(previous), "missing or unexpected earlier run")
    if previous:
        require(all(previous[k] == rec[k] for k in ("arch", "commit", "workload")), "changed resume identity")
    if final:
        require(rec["status"] == "pass" and rec["build_exit"] == 0, "builder did not succeed")
    else:
        require(rec["status"] == "failed" and rec["build_exit"] != 0, "expected failed compilation")
    sha = hashed(directory/"build.log", rec["build_log_sha256"])
    hashed(directory/"git.log", rec["git_log_sha256"])
    git = (directory/"git.log").read_bytes().splitlines()
    require(git and git[0] == rec["commit"].encode()
            and (previous or b"Cloning into 'src'..." in git), "missing guest GitHub checkout")
    launch, result, inputs, serial = boot(directory/"builder", arch, product)
    if previous:
        require(previous["layer"] == launch["layer"], "interrupted volume was replaced")
    if final:
        require(rec["builder"] == result and launch["image"] == rec["bootstrap"], "builder identity")
    args = launch["command"]
    require("-m" in args and args[args.index("-m")+1] == str(rec["memory_mib"])
            and sum("hostfwd=tcp:127.0.0.1:" in a and "-:22" in a for a in args) == 1,
            "builder memory or SSH forwarding differs")
    indexes = [f"/opt/apk/{repo}/{arch}/APKINDEX.tar.gz" for repo in ("main","community")]
    lines = invocation(inputs, serial, "apk verify " + " ".join(indexes))
    require(all(name+": OK" in lines for name in indexes), "APK indexes not verified")
    installed = package_log(invocation(inputs, serial, rebuild.APK))
    if not previous:
        require({"rust","cargo","git","clang23","go","rust-src"} <= installed.keys(),
                "incomplete initial package installation")
    record = dict(arch=arch, commit=rec["commit"], workload=rec["workload"],
                  report=digest(directory/"report.json"), log=sha, bootstrap=launch["image"],
                  git_log=rec["git_log_sha256"], serial=result["serial"], layer=result["layer"],
                  memory_mib=rec["memory_mib"], build_exit=rec["build_exit"],
                  build_seconds=rec["build_seconds"], before_fsck=fsck(directory/"before.fsck"),
                  packages_installed=len(installed),
                  tools={k:installed[k] for k in ("rust","cargo","git","go","clang23","rust-src",
                                                 "util-linux-dev") if k in installed})
    if final:
        record["after_fsck"] = fsck(directory/"after.fsck")
    supplement = directory/"apk-util-linux-dev.log"
    if supplement.exists():
        record["apk_supplement"] = extra_packages(supplement)
        require(not installed.keys() & record["apk_supplement"]["installed"].keys(),
                "duplicate apk supplement")
    return record


def linux_output(directory, rec, disk=None):
    arch = {"aarch64":"arm64", "x86_64":"x86_64"}[rec["arch"]]
    files = directory/"linux"
    require((files/".source-sha256").read_bytes() == (linux.SHA256 + "\n").encode(),
            "wrong kernel source")
    product = linux_product.verify(files, arch)
    sums = linux_product.checksums(product)
    log = (directory/"build.log").read_bytes()
    require(log.startswith((linux.ARCHIVE + ": OK\n").encode())
            and (files/"SHA256SUMS").read_bytes() == sums
            and log.endswith(sums), "Linux checksums differ from guest output")
    if disk is not None:
        for name in (*linux_product.artifacts(arch), "SHA256SUMS"):
            require(disk_cat(disk, f"{rebuild.WORK}/linux-out/{arch}/{name}") == (files/name).read_bytes(),
                    "Linux output differs from stopped work volume")
    product.update(source=linux.ARCHIVE, source_sha256=linux.SHA256, log=digest(directory/"build.log"))
    require(product == alpine.read(directory/"product.json"), "changed Linux output record")
    return dict(version="6.12", **product)


def reboot(directory, arch, product, expected):
    launch, result, inputs, serial = boot(directory/"boot", arch, product)
    require(launch["layer"] == digest(rebuild.TARGET/"alpine"/arch/"system.ext4"),
            "unexpected Alpine layer")
    lines = invocation(inputs, serial, "uname -m && cat /etc/alpine-release && apk --version")
    require(arch in lines and rebuild.VERSION in lines
            and any(s.startswith("apk-tools ") for s in lines), "reboot identity")
    invocation(inputs, serial, "echo rebooted > /var/tmp/selfhost && sync")
    require(expected == dict(status="pass", image=product["image"], serial=result["serial"], fsck=0),
            "wrong reboot record")
    return dict(boot=result["serial"], root=launch["layer"], after=result["layer"],
                fsck=fsck(directory/"reboot.fsck"), loader=product["slices"][arch]["loader_sha256"],
                kernel=product["products"][arch]["elfs"]["system/kernel.elf"])


def disk_cat(disk, path):
    return sp.check_output(["debugfs", "-R", f"cat {path}", disk], stderr=sp.PIPE)


def checkout(disk, expected):
    """Accept the original next checkout or a later SHA-pinned detached checkout."""
    base = rebuild.SOURCE+"/.git/"
    config = configparser.ConfigParser(interpolation=None, strict=False)
    config.read_string(disk_cat(disk, base+"config").decode())
    require(config.get('remote "origin"', "url", fallback=None) == rebuild.REMOTE,
            "wrong work volume origin")
    head = disk_cat(disk, base+"HEAD").strip()
    if head == b"ref: refs/heads/next":
        head = disk_cat(disk, base+"refs/heads/next").strip()
        if not head:
            packed = disk_cat(disk, base+"packed-refs").splitlines()
            refs = [line.split(b" ")[0] for line in packed if line.endswith(b" refs/heads/next")]
            require(len(refs) == 1, "ambiguous packed next branch")
            head = refs[0]
    require(head == expected.encode(), "work volume HEAD mismatch")


# Only this published script predates guest-side inventory validation.
LEGACY_SCRIPT = "1628e772d71ae55adb88cf227bb986ed0b8d553dec4cf6d4627232c7943c2683"


def committed(commit, path):
    require(re.fullmatch("[a-f0-9]{40}", commit), "invalid product commit")
    try:
        return sp.check_output(["git", "--no-replace-objects", "show", f"{commit}:{path}"],
                               cwd=alpine.ROOT, stderr=sp.PIPE, env=dict(os.environ, GIT_NO_LAZY_FETCH="1"))
    except sp.CalledProcessError:
        raise RuntimeError(f"missing historical source {commit}:{path}. "
                           f"Fetch the product commit before replay: git fetch {rebuild.REMOTE} {commit}") from None


def input_proof(rec, log, disk, manifest, count):
    commit = rec["commit"]
    path = "tools/selfhost/guest-build.sh"
    script = committed(commit, path)
    require(disk_cat(disk, rebuild.SOURCE+"/"+path) == script, "checkout script differs")
    script_sha = hashlib.sha256(script).hexdigest()
    marker = f"Verified {count} dependency files, manifest SHA-256 {manifest}".encode()
    if script_sha != LEGACY_SCRIPT:
        require(rec.get("input_manifest_sha256") == manifest and rec.get("input_files") == count
                and log.splitlines().count(marker) == 1, "missing in-guest dependency check")
        return dict(guest_script_sha256=script_sha, guest_verified_inputs=True,
                    stopped_inputs_rechecked=False)

    require("input_manifest_sha256" not in rec and "input_files" not in rec
            and marker not in log.splitlines(), "inconsistent legacy input record")
    # The full stopped disk was authenticated and fsck'd by audit(). Extract
    # only the dependency directories. Reuse the guest's exact inventory
    # checker, with lockfiles from this product revision, not the harness.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for name in ("files.jsonl", "manifest.json"):
            (root/name).write_bytes(disk_cat(disk, rebuild.WORK+"/"+name))
        for name in verify_inputs.LOCKS:
            dest = root/"locks"/name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(committed(commit, name))
        for name in ("vendor", "bootstrap"):
            sp.run(["debugfs", "-R", f"rdump {rebuild.WORK}/{name} .", disk],
                   cwd=root, check=True, stdout=sp.DEVNULL, stderr=sp.PIPE)
        require(verify_inputs.validate(root, commit, root/"locks", manifest) == (manifest, count),
                "stopped input mismatch")
    return dict(guest_script_sha256=script_sha, guest_verified_inputs=False,
                stopped_inputs_rechecked=True)


def glenda_output(directory, rec, inputs, disk):
    require(set(rec["reboot"]) == ARCHES, "full self-host needs all three ISA reboots")
    media = directory/"media"
    for arch in ARCHES:
        expected = media/f"bin/glenda-{arch}-alpine/release/{arch}"
        require(expected.is_dir() and expected.resolve() == expected.absolute()
                and alpine.binaries(media, arch) == expected, "missing private guest binaries")
    product = alpine.inspect(media, sorted(ARCHES))
    require(product == alpine.read(directory/"product.json") and rec["image"] == product["image"]
            and product["image"] != rec["bootstrap"], "boot media does not match guest product")
    log = (directory/"build.log").read_bytes()
    expected = f"{rec['image']}  target/{rebuild.UNIVERSAL}/glenda.img\n"
    marker = f"3 ISA(s), kernel FatELF SHA-256 {product['catalog']['sha256']}"
    require(log.endswith(expected.encode()) and marker.encode() in log.splitlines(),
            "missing in-guest media checksums")
    require(inputs is not None and disk is not None, "provide the dependency tree and stopped work disk")
    manifest, count = verify_inputs.validate(inputs, rec["commit"])
    require(disk_cat(disk, rebuild.WORK+"/manifest.json") == (inputs/"manifest.json").read_bytes()
            and disk_cat(disk, rebuild.WORK+"/files.jsonl") == (inputs/"files.jsonl").read_bytes(),
            "guest input records do not match")
    proof = input_proof(rec, log, disk.absolute(), manifest, count)
    # Collect only fixed paths. Neither a checkout nor a signing key leaves the volume.
    require(disk_cat(disk, rebuild.SOURCE+"/target/selfhost/commit").strip() == rec["commit"].encode()
            and disk_cat(disk, rebuild.SOURCE+"/target/"+rebuild.UNIVERSAL+"/glenda.img")
            == (media/"glenda.img").read_bytes(), "unexpected guest output")
    reboots = {a: reboot(directory/a, a, product, rec["reboot"][a]) for a in sorted(ARCHES)}
    require(all(len(p["elfs"]) == 25 for p in product["products"].values()), "incomplete ELF set")
    return dict(image=product["image"], manifest=product["manifest"], reboots=reboots,
                input_manifest_sha256=manifest, input_files=count, **proof,
                kernel_fatelf=product["catalog"]["sha256"],
                modules=len(product["catalog"]["modules"]), routes=len(product["resolved"]))


def audit(directory, previous, bootstrap, inputs, disk, anchor=None):
    """Read only completed work volumes. No SSH credentials or raw logs are published."""
    if anchor:
        hashed(directory/"report.json", anchor)
    rec = alpine.read(directory/"report.json")
    attempts = []
    for old in previous:
        attempts.append(history(old, attempts[-1] if attempts else None, False))
    original = alpine.inspect(bootstrap, [rec["arch"]])
    attempts.append(history(directory, attempts[-1] if attempts else None, True, original))
    if disk is not None:
        require(disk.is_file() and not disk.is_symlink(), "invalid work volume")
        hashed(disk, attempts[-1]["layer"])
        sp.run(["e2fsck", "-fn", disk], check=True, stdout=sp.PIPE, stderr=sp.STDOUT)
        checkout(disk, rec["commit"])
        installed = disk_cat(disk, "/lib/apk/db/installed")
        for attempt in attempts:
            packages = attempt["tools"] | attempt.get("apk_supplement", {}).get("installed", {})
            for name, version in packages.items():
                require(f"P:{name}\nV:{version}\n".encode() in installed, "apk database mismatch")
    hashed(directory/"product.json", rec["product_sha256"])
    if rec["workload"] == "linux":
        product = linux_output(directory, rec, disk)
    else:
        product = glenda_output(directory, rec, inputs, disk)
    for row in attempts:
        del row["layer"]
    return dict(format="glenda-builder-evidence-1", remote=rebuild.REMOTE,
                attempts=attempts, product=product, product_sha256=rec["product_sha256"],
                stopped_volume_rechecked=disk is not None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="successful private rebuild.py report directory")
    parser.add_argument("--previous", action="append", default=[], type=Path,
                        help="earlier failed attempt, oldest first; repeat for each --resume")
    parser.add_argument("--bootstrap", required=True, type=Path,
                        help="original Glenda image with the ELF files used for the final attempt")
    parser.add_argument("--inputs", type=Path, help="verified inputs.py tree for Glenda builds")
    parser.add_argument("--disk", type=Path, help="stopped work volume, required for Glenda builds")
    parser.add_argument("--sha256", help="known digest of the final private report.json")
    parser.add_argument("--output", type=Path, help="new path for the public summary")
    args = parser.parse_args()
    os.umask(0o077)
    record = audit(args.directory, args.previous, args.bootstrap, args.inputs, args.disk, args.sha256)
    data = json.dumps(record, indent=2, sort_keys=True) + "\n"
    if args.output:
        with args.output.open("x") as out:
            out.write(data)
    else:
        sys.stdout.write(data)


if __name__ == "__main__":
    main()
