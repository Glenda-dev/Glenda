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
import interrupted_builder
from rebuild import alpine, digest, linux, linux_product, require, verify_inputs
from console import command_interval

HEX = re.compile(r"[0-9a-f]{64}")
ARCHES = frozenset(alpine.THREE)


def hashed(path, expected):
    require(HEX.fullmatch(expected) and digest(path) == expected, f"changed {path.name}")
    return expected


def fsck(path):
    return rebuild.checked_fsck(path)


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


def boot(directory, arch, product=None, *, allow_interruption=False):
    launch = alpine.read(directory/"launch.json")
    result = alpine.read(directory/"result.json")
    args = launch["command"]
    require(arch in alpine.SUPPORTED and launch["arch"] == arch
            and launch["uefi"] == alpine.media.PLATFORMS[arch][1]
            and Path(args[0]).name == f"qemu-system-{arch}"
            and not set(args) & {"-kernel", "-initrd", "-append"}
            and any("if=pflash" in a for a in args), "unexpected QEMU launch")
    interrupted = allow_interruption and result["returncode"] == -9
    require(type(result["returncode"]) is int and (result["returncode"] == 0 or interrupted)
            and HEX.fullmatch(result["layer"])
            and HEX.fullmatch(launch["layer"]), "incomplete guest exit")
    hashed(directory/"serial.log", result["serial"])
    serial = (directory/"serial.log").read_bytes()
    if interrupted:
        require(product is None and HEX.fullmatch(launch["image"]) and HEX.fullmatch(launch["manifest"])
                and rebuild.clean_shutdown(serial, interrupted=True),
                "invalid interrupted builder")
    else:
        require(rebuild.clean_shutdown(serial), "incomplete Glenda shutdown")
    if product is not None:
        require(launch["image"] == product["image"] and launch["manifest"] == product["manifest"],
                "wrong boot product")
        alpine.verify_services(serial, product)
    return launch, result, alpine.read(directory/"input.json"), serial


def package_evidence(directory, rec, inputs, serial):
    """A new bootstrap cannot be replayed as a legacy all-serial install."""
    arch, resume = rec["arch"], rec["resume"]
    verify = "apk verify " + " ".join(rebuild.indexes(arch))
    rebuild.verified(invocation(inputs, serial, verify), arch)
    path = directory/rebuild.SSH_LOG
    commands = [row["data"].split("; printf ", 1)[0] for row in inputs]
    if rebuild.BOOTSTRAP not in commands and "apk_ssh_sha256" not in rec and not os.path.lexists(path):
        return package_log(invocation(inputs, serial, rebuild.APK))

    require("apk_ssh_sha256" in rec and path.is_file() and not path.is_symlink(),
            "missing SSH package evidence")
    hashed(path, rec["apk_ssh_sha256"])
    log = alpine.read(path)
    end = log["serial_bytes"]
    require(type(end) is int and 0 < end <= len(serial), "invalid SSH serial boundary")
    expected = rebuild.apk_record(directory, serial[:end], rec, log["steps"])
    require(path.read_bytes() == json.dumps(expected, sort_keys=True).encode() + b"\n",
            "wrong SSH package binding")
    require([c for c in commands if c.startswith("apk ")] == [verify, rebuild.BOOTSTRAP]
            and commands.count(rebuild.PRISTINE) == int(not resume), "ambiguous installation")
    if not resume:
        invocation(inputs, serial, rebuild.PRISTINE)
        require(commands.index(verify) < commands.index(rebuild.PRISTINE) < commands.index(rebuild.BOOTSTRAP),
                "late initial-volume check")
    daemon = rebuild.daemon_packages(invocation(inputs, serial, rebuild.BOOTSTRAP), resume)
    # The last command before the authenticated SSH phase must establish
    # readiness. Include the successful temporary authorization in the binding.
    before = [row for row in inputs if row["offset"] < end]
    create = interrupted_builder.CREATE
    invocation(before, serial[:end], create)
    pos = commands.index(create)
    auth = commands[pos+1]
    ready = commands[len(before)-1]
    require(commands.index(rebuild.BOOTSTRAP) < pos and pos+1 < len(before)-1
            and re.fullmatch(rf"echo '{interrupted_builder.PUBLIC}' >/root/\.ssh/authorized_keys", auth)
            and re.fullmatch(r"sleep 1 && kill -0 \$\(cat /run/glenda-ssh-[a-f0-9]{12}\.proc\)", ready),
            "missing SSH authorization")
    for command in (auth, ready):
        invocation(before, serial[:end], command)
    return rebuild.check_steps(log["steps"], daemon, rec["workload"], resume)


def history(directory, previous, final, product=None):
    """Keep failures and subsequent attempts linked by the whole-volume digest."""
    rec = alpine.read(directory/"report.json")
    arch = rec["arch"]
    require(rec["remote"] == rebuild.REMOTE and re.fullmatch("[0-9a-f]{40}", rec["commit"])
            and rec["workload"] in ("linux", "glenda")
            and arch in (alpine.SUPPORTED if rec["workload"] == "glenda" else linux_product.GUEST_ARCH),
            "unsupported builder or source")
    require(rec["resume"] is bool(previous), "missing or unexpected earlier run")
    if previous:
        require(all(previous[k] == rec[k] for k in ("arch", "commit", "workload")), "changed resume identity")
        require(all(previous.get(k) == rec.get(k) for k in ("input_manifest_sha256", "input_files")),
                "changed resume inputs")
    require(type(rec.get("build_exit")) is int, "missing or invalid recorded build exit")
    if final:
        require(rec["status"] == "pass" and rec["build_exit"] == 0, "builder did not succeed")
    else:
        require(rec["status"] == "failed" and rec["build_exit"] != 0, "expected failed compilation")
    sha = hashed(directory/"build.log", rec["build_log_sha256"])
    hashed(directory/"git.log", rec["git_log_sha256"])
    git = (directory/"git.log").read_bytes().splitlines()
    require(git and git[0] == rec["commit"].encode()
            and (previous or b"Cloning into 'src'..." in git), "missing guest GitHub checkout")
    # Cleanly stopped failed builds can have the same sidecars. Select
    # the exception only by the paired SSH and QEMU exits, then require both.
    allow = not final and rec["build_exit"] == 255
    launch, result, inputs, serial = boot(directory/"builder", arch, product, allow_interruption=allow)
    interrupted = result["returncode"] == -9
    if interrupted:
        require((directory/"build.log").stat().st_size > 0, "empty interrupted build log")
    if previous:
        require(previous["layer"] == launch["layer"], "interrupted volume was replaced")
    if final:
        require(rec["builder"] == result and launch["image"] == rec["bootstrap"], "builder identity")
    args = launch["command"]
    require("-m" in args and args[args.index("-m")+1] == str(rec["memory_mib"])
            and sum("hostfwd=tcp:127.0.0.1:" in a and "-:22" in a for a in args) == 1,
            "builder memory or SSH forwarding differs")
    installed = package_evidence(directory, rec, inputs, serial)
    tools = rebuild.BUILD_TOOLS[rec["workload"]]
    if not previous:
        require(set(tools) <= installed.keys(), "incomplete initial package installation")
    record = dict(arch=arch, commit=rec["commit"], workload=rec["workload"],
                  report=digest(directory/"report.json"), log=sha, bootstrap=launch["image"],
                  git_log=rec["git_log_sha256"], serial=result["serial"], layer=result["layer"],
                  memory_mib=rec["memory_mib"], build_exit=rec["build_exit"],
                  build_seconds=rec["build_seconds"], before_fsck=fsck(directory/"before.fsck"),
                  packages_installed=len(installed),
                  tools={k:installed[k] for k in (*tools, "util-linux-dev") if k in installed})
    for key in ("input_manifest_sha256", "input_files", "apk_ssh_sha256"):
        if key in rec:
            record[key] = rec[key]
    if interrupted:
        record.update(interrupted=True, returncode=result["returncode"],
                      stopped_fsck=interrupted_builder.stopped(directory, launch, result))
    if final:
        record["after_fsck"] = fsck(directory/"after.fsck")
    supplement = directory/"apk-util-linux-dev.log"
    if supplement.exists():
        record["apk_supplement"] = extra_packages(supplement)
        require(not installed.keys() & record["apk_supplement"]["installed"].keys(),
                "duplicate apk supplement")
    return record


def disk_digest(disk, path):
    # Never buffer a complete vmlinux or GPT in the auditor.
    with sp.Popen(["debugfs", "-R", f"cat {path}", disk], stdout=sp.PIPE, stderr=sp.DEVNULL) as proc:
        result = hashlib.file_digest(proc.stdout, "sha256").hexdigest()
        require(proc.wait() == 0, "cannot read stopped work volume")
        return result


def linux_output(directory, rec, disk=None):
    arch = linux_product.GUEST_ARCH[rec["arch"]]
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
        script = "tools/selfhost/linux-build.sh"
        require(disk_cat(disk, rebuild.SOURCE+"/"+script) == committed(rec["commit"], script)
                and disk_cat(disk, f"{rebuild.WORK}/linux-6.12/.source-sha256") == (files/".source-sha256").read_bytes()
                and disk_digest(disk, rebuild.WORK+"/"+linux.ARCHIVE) == linux.SHA256,
                "Linux source differs from stopped work volume")
        for name, sha in (product["sha256"] | {"SHA256SUMS": hashlib.sha256(sums).hexdigest()}).items():
            require(disk_digest(disk, f"{rebuild.WORK}/linux-out/{arch}/{name}") == sha,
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


def disk_entries(disk, inode):
    """Use only numeric inode references. Never let debugfs resolve guest links."""
    raw = sp.check_output(["debugfs", "-R", f"ls -p <{inode}>", disk], stderr=sp.PIPE)
    entries = {}
    for line in raw.rstrip(b"\n").split(b"\n"):
        item = re.fullmatch(rb"/([0-9]+)/([0-7]+)/[0-9]+/[0-9]+/([^/]+)/([0-9]*)/", line)
        require(item is not None, "malformed source directory")
        ino, mode, name, size = item.groups()
        require(name not in entries and int(ino) > 0, "invalid source entry")
        entries[name] = (int(ino), int(mode, 8), int(size or 0))
    require(entries.pop(b".", (0,))[0] == inode and entries.pop(b"..", None),
            "invalid source directory")
    return entries


def trusted_git(commit, *args):
    require(re.fullmatch("[a-f0-9]{40}", commit), "invalid product commit")
    try:
        return sp.check_output(["git", "--no-replace-objects", *args], cwd=alpine.ROOT,
                               env=dict(os.environ, GIT_NO_LAZY_FETCH="1"), stderr=sp.PIPE)
    except sp.CalledProcessError:
        raise RuntimeError(f"Missing source for {commit}. Run git fetch {rebuild.REMOTE} {commit} "
                           "before replay.") from None


def source_tree(disk, commit):
    """Compare the stopped checkout against trusted host Git objects, never guest Git."""
    head = trusted_git(commit, "cat-file", "commit", commit).split(b"\n", 1)[0]
    require(re.fullmatch(rb"tree [0-9a-f]{40}", head), "invalid source tree")
    tree = head[5:].decode()
    expected = {}
    listing = trusted_git(commit, "ls-tree", "-r", "-t", "-l", "-z", tree)
    for entry in listing.split(b"\0")[:-1]:
        meta, path = entry.split(b"\t", 1)
        mode, _, oid, length = meta.split()
        require(mode in (b"040000", b"100644", b"100755", b"120000"), "unsupported source type")
        expected[path] = (int(mode, 8), oid, length)

    inode = 2
    for component in rebuild.SOURCE.strip("/").encode().split(b"/"):
        inode, mode, _ = disk_entries(disk, inode).get(component, (0, 0, 0))
        require(mode & 0o170000 == 0o040000, "missing or indirect checkout")
    todo = [(inode, b"")]
    count = 0
    while todo:
        inode, prefix = todo.pop()
        for name, (ino, mode, size) in disk_entries(disk, inode).items():
            path = prefix + name
            if path in (b".git", b"target"):
                require(mode & 0o170000 == 0o040000, "indirect source exclusion")
                continue
            require(path in expected, "unexpected source path")
            want, oid, length = expected.pop(path)
            require(mode & 0o170000 == want & 0o170000, "source type mismatch")
            if want == 0o040000:
                todo.append((ino, path + b"/"))
                continue
            require(size == int(length), "source length mismatch")
            if want == 0o120000 and size < 60:
                stat = sp.check_output(
                    ["debugfs", "-R", f"stat <{ino}>", disk], stderr=sp.PIPE, env=dict(os.environ, LC_ALL="C"))
                link = re.search(rb'^Fast link dest: "(.*)"$', stat, re.M)
                require(link is not None, "invalid inline source link")
                data = link[1]
            else:
                if want != 0o120000:
                    require(mode & 0o100 == want & 0o100, "source executable bit mismatch")
                data = disk_cat(disk, f"<{ino}>")
            # Recompute Git's blob ID, including the exact byte count and header.
            h = hashlib.sha1(f"blob {size}\0".encode())
            h.update(data)
            require(len(data) == size and h.hexdigest().encode() == oid, "source content mismatch")
            count += 1
    require(not expected and count > 0, "missing source files")
    return dict(source_tree=tree, source_files=count)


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
    return trusted_git(commit, "show", f"{commit}:{path}")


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


def glenda_output(directory, rec, inputs, disk, four_targets=False):
    targets = frozenset(alpine.SUPPORTED) if four_targets else ARCHES
    require(set(rec["reboot"]) == targets,
            "full self-host needs all four ISA reboots" if four_targets else "full self-host needs all three ISA reboots")
    media = directory/"media"
    for arch in targets:
        expected = media/f"bin/glenda-{arch}-alpine/release/{arch}"
        require(expected.is_dir() and expected.resolve() == expected.absolute()
                and alpine.binaries(media, arch) == expected, "missing private guest binaries")
    product = alpine.inspect(media, sorted(targets))
    require(set(product["slices"]) == set(product["products"]) == targets, "wrong product target set")
    require(product == alpine.read(directory/"product.json") and rec["image"] == product["image"]
            and product["image"] != rec["bootstrap"], "boot media does not match guest product")
    log = (directory/"build.log").read_bytes()
    expected = f"{rec['image']}  target/{rebuild.UNIVERSAL}/glenda.img\n"
    marker = f"{len(targets)} ISA(s), kernel FatELF SHA-256 {product['catalog']['sha256']}"
    require(log.endswith(expected.encode()) and marker.encode() in log.splitlines(),
            "missing in-guest media checksums")
    require(inputs is not None and disk is not None, "provide the dependency tree and stopped work disk")
    manifest, count = verify_inputs.validate(inputs, rec["commit"], four_targets=four_targets)
    require(disk_cat(disk, rebuild.WORK+"/manifest.json") == (inputs/"manifest.json").read_bytes()
            and disk_cat(disk, rebuild.WORK+"/files.jsonl") == (inputs/"files.jsonl").read_bytes(),
            "guest input records do not match")
    proof = input_proof(rec, log, disk.absolute(), manifest, count)
    require(not four_targets or proof["guest_verified_inputs"], "four targets need in-guest verification")
    # Collect only fixed paths. Neither a checkout nor a signing key leaves the volume.
    require(disk_cat(disk, rebuild.SOURCE+"/target/selfhost/commit").strip() == rec["commit"].encode()
            and disk_digest(disk, rebuild.SOURCE+"/target/"+rebuild.UNIVERSAL+"/glenda.img")
            == product["image"], "unexpected guest output")
    reboots = {a: reboot(directory/a, a, product, rec["reboot"][a]) for a in sorted(targets)}
    require(all(len(p["elfs"]) == 25 for p in product["products"].values()), "incomplete ELF set")
    require(len({boot["boot"] for boot in reboots.values()}) == len(targets), "duplicate reboot transcript")
    return dict(image=product["image"], manifest=product["manifest"], reboots=reboots,
                input_manifest_sha256=manifest, input_files=count, **proof,
                kernel_fatelf=product["catalog"]["sha256"],
                modules=len(product["catalog"]["modules"]), routes=len(product["resolved"]))


def recovery_link(old, current, previous, attempt):
    """A recovered boot must retire exactly the preceding trial authorization."""
    report = alpine.read(current/"report.json")
    if not previous or not previous.get("interrupted"):
        require("recovered_from" not in report, "unexpected recovery claim")
        return
    require(report.get("recovered_from") == previous["report"], "wrong interrupted build report")
    key = interrupted_builder.credential(old)
    cleanup = interrupted_builder.cleanup(key)
    inputs = alpine.read(current/"builder/input.json")
    raw = (current/"builder/serial.log").read_bytes()
    invocation(inputs, raw, cleanup)
    invocation(inputs, raw, interrupted_builder.CREATE)
    commands = [row["data"] for row in inputs]
    retired, = [i for i, s in enumerate(commands) if s.startswith(cleanup+";")]
    created, = [i for i, s in enumerate(commands) if s.startswith(interrupted_builder.CREATE+";")]
    require(retired < created and not any(key in s for s in commands[created:]),
            "stale or reused builder authorization")
    attempt["recovered_from"] = previous["report"]


def audit(directory, previous, bootstrap, inputs, disk, anchor=None, four_targets=False):
    """Read only completed work volumes. No SSH credentials or raw logs are published."""
    if anchor:
        hashed(directory/"report.json", anchor)
    rec = alpine.read(directory/"report.json")
    require(not four_targets or rec["workload"] == "glenda", "four targets require Glenda")
    allowed = linux_product.GUEST_ARCH if rec["workload"] == "linux" else (
        alpine.SUPPORTED if four_targets else ARCHES)
    require(rec["arch"] in allowed, "unsupported builder")
    attempts = []
    for old in previous:
        attempts.append(history(old, attempts[-1] if attempts else None, False))
    original = alpine.inspect(bootstrap, [rec["arch"]])
    attempts.append(history(directory, attempts[-1] if attempts else None, True, original))
    paths = [*previous, directory]
    for i, path in enumerate(paths):
        recovery_link(paths[i-1] if i else None, path, attempts[i-1] if i else None, attempts[i])
    for key in ("report", "serial"):
        require(len({row[key] for row in attempts}) == len(attempts), "duplicate build attempt")
    if disk is not None:
        require(disk.is_file() and not disk.is_symlink(), "invalid work volume")
        hashed(disk, attempts[-1]["layer"])
        sp.run(["e2fsck", "-fn", disk], check=True, stdout=sp.PIPE, stderr=sp.STDOUT)
        sources = source_tree(disk, rec["commit"])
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
        product = glenda_output(directory, rec, inputs, disk, four_targets)
    for row in attempts:
        del row["layer"]
        row.pop("input_manifest_sha256", None)
        row.pop("input_files", None)
    return dict(format="glenda-builder-evidence-2", remote=rebuild.REMOTE,
                attempts=attempts, product=product, product_sha256=rec["product_sha256"],
                stopped_volume_rechecked=disk is not None, **(sources if disk is not None else {}))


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
    parser.add_argument("--four-targets", action="store_true", help="require all four Glenda reboots")
    parser.add_argument("--output", type=Path, help="new path for the public summary")
    args = parser.parse_args()
    os.umask(0o077)
    record = audit(args.directory, args.previous, args.bootstrap, args.inputs, args.disk, args.sha256, args.four_targets)
    data = json.dumps(record, indent=2, sort_keys=True) + "\n"
    if args.output:
        with args.output.open("x") as out:
            out.write(data)
    else:
        sys.stdout.write(data)


if __name__ == "__main__":
    main()
