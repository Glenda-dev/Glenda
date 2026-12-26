#!/usr/bin/env python3
"""Build from GitHub inside Glenda, export verified media, then reboot each slice.

A fresh volume.py disk must carry the signed tool mirror and the inputs.py
payload for the published commit. Only the bootstrap and shutdown use the
serial console. Send source, toolchain and build commands over SSH.
"""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import subprocess as sp
import sys
import time

sys.dont_write_bytecode = True
from run import command
import ssh
import interrupted_builder
import linux
import linux_product
import verify_inputs
from console import Guest, IMAGE, TARGET, copy_layer, digest, require
import accept as alpine
from rootfs import VERSION

REMOTE = "https://github.com/Glenda-dev/Glenda.git"
WORK = "/opt/work"
SOURCE = WORK + "/src"
UNIVERSAL = "image/glenda-alpine/release/universal"
ADD = ("apk --no-network --no-cache --no-progress --repositories-file /dev/null "
       "-X /opt/apk/main -X /opt/apk/community add ")
APK = ADD + "$(cat /opt/apk/packages.txt)"
BOOTSTRAP = ADD + "$(grep -E '^dropbear(-openrc)?=' /opt/apk/packages.txt)"
DAEMON = {"dropbear", "dropbear-openrc", "skalibs-libs", "utmps-libs"}
PRISTINE = "test ! -e /opt/work/src && ! apk info -e git && ! apk info -e clang23 && ! apk info -e dropbear"
SSH_LOG = "apk-ssh.json"
BUILD_TOOLS = {
    "glenda": ("git", "cargo", "rust", "rust-src", "clang23", "lld23", "go", "dropbear"),
    "linux": ("git", "clang23", "lld23", "llvm", "make", "build-base", "python3", "dropbear"),
}


def image_path(arches):
    return UNIVERSAL if len(arches) > 1 else f"image/glenda-{arches[0]}-alpine/release/{arches[0]}"


def checked_fsck(log):
    # e2fsck -fn can return zero after skipping recovery of a dirty journal.
    data = log.read_bytes()
    require(all(b"Pass %d:" % n in data for n in range(1, 6))
            and b" files (" in data and b" blocks" in data
            and not re.search(rb"warning|unexpected|journal recovery", data, re.I),
            "incomplete volume check or journal recovery required")
    return digest(log)


def check_volume(disk, log):
    with log.open("xb") as stream:
        sp.run(["e2fsck", "-fn", disk], stdout=stream, stderr=sp.STDOUT, check=True,
               env=dict(os.environ, LC_ALL="C"))
    checked_fsck(log)


def clean_shutdown(serial, *, interrupted=False):
    # Successful earlier flushes cannot establish the final volume's health.
    return (b"GLENDA:FLUSH status=0" in serial
            and not re.search(rb"GLENDA:FLUSH(?! status=0(?:\s|$))", serial)
            and not any(tag in serial for tag in (b"GLENDA:FAIL", b"GLENDA:BLOCK_ERROR",
                                                   b"GLENDA:STOP_FAILED"))
            and (b"GLENDA:ENVIRONMENT_REAPED" in serial) != interrupted)


def record_interruption(output, disk, report):
    """Guest.__exit__ records result.json only after the emulator has stopped."""
    result_path = output/"builder/result.json"
    if report.get("build_exit") != 255 or not result_path.is_file():
        return
    result = alpine.read(result_path)
    if result["returncode"] != -9:
        return
    check_volume(disk, output/"stopped.fsck")
    fingerprint = digest(disk)
    require(fingerprint == result["layer"], "stopped disk changed after interruption")
    with (output/"stopped.sha256").open("xb") as record:
        record.write(fingerprint.encode() + b"  " + os.fsencode(disk) + b"\n")
    interrupted_builder.stopped(output, alpine.read(output/"builder/launch.json"), result)


def checkout(commit, resume=False):
    require(re.fullmatch("[a-f0-9]{40}", commit), "invalid Git revision")
    # An interrupted apk transaction or clone can leave no checkout. Never
    # replace an existing tree, even when resuming a previous attempt.
    existing = "test -d src/.git" if resume else "exit 1"
    git = "git -c pack.threads=1 -c index.threads=1 -c http.version=HTTP/1.1"
    return (f"set -eu; cd {WORK}; test ! -L src; "
            f"if test -e src; then {existing}; else "
            f"{git} clone --no-checkout --depth=1 --branch next --single-branch {REMOTE} src; "
            # The branch can advance during a lengthy in-guest apk install.
            f"if test \"$(git -C src rev-parse HEAD)\" != {commit}; then "
            f"{git} -C src fetch --depth=1 origin {commit}; fi; "
            f"{git} -C src checkout --detach {commit}; fi; cd src; "
            f'test "$(git remote get-url origin)" = "{REMOTE}"; '
            f'test "$(git rev-parse --verify HEAD)" = {commit}; '
            'changes=$(git status --porcelain); test -z "$changes"; git fsck --no-dangling; git rev-parse HEAD; sync')


def clone_source(client, args, report):
    """Retry only a failed initial Git transport, within the original SSH budget."""
    command = checkout(args.commit, args.resume)
    deadline = time.monotonic() + 900
    path = args.output/"git.log"
    failures = b""
    for delay in (2, 5, None):
        remaining = deadline - time.monotonic()
        require(remaining > 0, "GitHub checkout timed out")
        git = client.run(command, timeout=remaining)
        # Keep the verified commit on the first line for independent replay.
        path.write_bytes(git.stdout + git.stderr + failures)
        if git.returncode == 0 and git.stdout == (args.commit+"\n").encode():
            report["git_log_sha256"] = digest(path)
            return
        # A fresh checkout always refuses any residual src (including a
        # symlink). Never discard a partial clone or reuse one without review.
        if (args.resume or delay is None or git.returncode != 128 or git.stdout
                or not git.stderr.startswith(b"Cloning into 'src'...\n")
                or not re.search(rb"(?:Connection reset by peer|Could not resolve host: github\.com"
                                 rb"|Failed to connect to github\.com port 443|Connection timed out)",
                                 git.stderr)
                or time.monotonic() + delay >= deadline):
            break
        failures += b"\nEarlier Git transport failure:\n" + git.stderr
        time.sleep(delay)
    raise RuntimeError("GitHub checkout failed")


def indexes(arch):
    return [f"/opt/apk/{repo}/{arch}/APKINDEX.tar.gz" for repo in ("main", "community")]


def verified(lines, arch):
    require([line for line in lines if line.endswith(": OK")] == [p + ": OK" for p in indexes(arch)]
            and not any("ERROR:" in line for line in lines), "APK indexes not verified")


def installed(lines):
    """Accept only one successful transaction, including an empty resume."""
    totals = [line for line in lines if line.startswith("OK:")]
    require(len(totals) == 1 and re.fullmatch(r"OK: [0-9.]+ [KMG]iB in [1-9][0-9]* packages", totals[0])
            and not any("ERROR:" in line or "WARNING:" in line for line in lines),
            "apk installation failed")
    result = {}
    steps = []
    for line in lines:
        if not line.startswith("("):
            continue
        match = re.fullmatch(r"\( *(\d+)/(\d+)\) Installing ([-a-zA-Z0-9._+]+) \(([-a-zA-Z0-9._+]+)\)", line)
        require(match and match[3] not in result, "invalid or repeated package")
        steps.append((int(match[1]), int(match[2])))
        result[match[3]] = match[4]
    require(steps == [(i+1, len(result)) for i in range(len(result))], "incomplete package transaction")
    return result


def daemon_packages(lines, resume):
    selected = installed(lines)
    require(selected.keys() <= DAEMON and (resume or selected.keys() == DAEMON),
            "unexpected Dropbear bootstrap")
    return selected


def bootstrap(guest, arch, resume):
    guest.expect("/ # ", 480)
    guest.command("echo nameserver 10.0.2.3 > /etc/resolv.conf")
    guest.expect("/ # ")
    _, output = guest.command("apk verify " + " ".join(indexes(arch)), 180)
    verified(output.splitlines(), arch)
    guest.expect("/ # ")
    if not resume:
        guest.command(PRISTINE)
        guest.expect("/ # ")
    _, output = guest.command(BOOTSTRAP, 1800)
    return daemon_packages(output.splitlines(), resume)


def ssh_steps(workload):
    return ((APK + " 2>&1", 1800),
            ("apk info -e " + " ".join(BUILD_TOOLS[workload]) + " && sync", 240))


def check_steps(steps, daemon, workload, resume):
    commands = ssh_steps(workload)
    require(len(steps) == len(commands), "incomplete SSH package log")
    for step, (cmd, _) in zip(steps, commands):
        require(set(step) == {"command", "exit", "stdout", "stderr"} and step["command"] == cmd
                and type(step["exit"]) is int and step["exit"] == 0 and step["stderr"] == "",
                "failed SSH package command")
    lines = steps[0]["stdout"].splitlines()
    added = installed(lines)
    require(lines[-1].startswith("OK:") and not added.keys() & DAEMON, "duplicate bootstrap package")
    tools = BUILD_TOOLS[workload]
    require(steps[1]["stdout"] == "".join(name + "\n" for name in tools), "wrong tool inventory")
    combined = daemon | added
    require(resume or set(tools) <= combined.keys(), "missing in-guest tools")
    return combined


def apk_record(directory, serial, report, steps):
    # Bind the SSH results to this particular launch and completed serial
    # authorization, without copying the temporary client key into this log.
    return dict(arch=report["arch"], workload=report["workload"], resume=report["resume"],
                commit=report["commit"], launch=digest(directory/"builder/launch.json"),
                serial_bytes=len(serial), serial_sha256=hashlib.sha256(serial).hexdigest(), steps=steps)


def install(client, output, report, daemon):
    steps = []
    record = apk_record(output, client.guest.serial, report, steps)
    with (output/SSH_LOG).open("xb") as stream:
        try:
            for cmd, timeout in ssh_steps(report["workload"]):
                result = client.run(cmd, timeout=timeout)
                steps.append(dict(command=cmd, exit=result.returncode, stdout=result.stdout.decode(),
                                  stderr=result.stderr.decode()))
                require(result.returncode == 0 and not result.stderr, "SSH package command failed")
            check_steps(steps, daemon, report["workload"], report["resume"])
        finally:
            stream.write(json.dumps(record, sort_keys=True).encode() + b"\n")
    report["apk_ssh_sha256"] = digest(output/SSH_LOG)


def run_build(client, args, report):
    if args.show_ssh:
        print("Temporary SSH command", shlex.join(map(os.fspath, client.args)), flush=True)
    probe = ("clang --version; make --version; python3 --version" if args.linux
             else "rustc --version; go version")
    versions = client.run(f"set -e; uname -m; apk --version; git --version; {probe}; df -h /", timeout=180)
    require(versions.returncode == 0 and versions.stdout.splitlines()[0].decode() == args.arch, "wrong builder")
    report["tools"] = versions.stdout.decode().splitlines()
    print("Toolchain installed", *report["tools"], sep="\n", flush=True)
    clone_source(client, args, report)
    print("GitHub HEAD", args.commit, flush=True)
    prefix = ""
    script = "guest-build.sh " + " ".join(args.targets)
    if args.linux:
        script = "linux-build.sh " + args.arch
    else:
        wanted = report["input_manifest_sha256"]
        current = client.run(f"cd {WORK} && sha256sum manifest.json", timeout=120)
        require(current.returncode == 0 and current.stdout == f"{wanted}  manifest.json\n".encode(),
                "guest dependency manifest differs from the host input")
        prefix = f"export GLENDA_INPUT_SHA256={wanted}; "
    start = time.monotonic()
    with (args.output/"build.log").open("xb") as out:
        result = client.run(f"{prefix}cd {SOURCE} && exec bash tools/selfhost/{script}", timeout=args.timeout, log=out)
    report["build_seconds"] = round(time.monotonic()-start, 2)
    report["build_exit"] = result.returncode
    report["build_log_sha256"] = digest(args.output/"build.log")
    require(result.returncode == 0, f"guest build exited {result.returncode}, inspect build.log")
    if args.linux:
        return
    directory = SOURCE + "/target/" + image_path(args.targets)
    check = client.run(f"cd {directory} && sha256sum glenda.img && sync", timeout=480)
    require(check.returncode == 0 and re.fullmatch(rb"[a-f0-9]{64}  glenda.img\n", check.stdout),
            "no guest-built image digest")
    report["image"] = check.stdout.split()[0].decode()


def shutdown_builder(guest, report, primary=None):
    try:
        if guest.proc.poll() is None:
            guest.expect("/ # ", 120)
            guest.command("sync", 360)
            guest.expect("/ # ")
            guest.send("exit 0")
            guest.finish(360)
        require(clean_shutdown(guest.serial), "builder shutdown failure")
    except Exception as error:
        # Keep the original checkout/build failure visible even if sync also
        # fails. Guest.__exit__ still stops the VM and seals the transcript.
        report["shutdown_failed"] = True
        if primary is None:
            raise
        primary.add_note(f"Builder shutdown also failed ({type(error).__name__}). Inspect the private boot log.")


@contextmanager
def provision(args, report):
    """Boot the builder, install its tools, and yield the authenticated SSH client."""
    disk = args.disk
    check_volume(disk, args.output/"before.fsck")
    cleanup = interrupted_builder.prepare(args.interrupted, disk, report) if args.interrupted else None
    with ssh.Forward() as channel:
        def launch(arch, image, disk, temporary):
            return channel.forward(command(arch, image, disk, temporary, memory_mib=args.memory_mib, persist=True))

        with Guest(args.arch, args.output/"builder", disk, args.image, cmd_builder=launch) as guest:
            print("Booting builder", args.arch, flush=True)
            try:
                daemon = bootstrap(guest, args.arch, args.resume)
                if cleanup:
                    guest.expect("/ # ", 120)
                    guest.command(cleanup, 360)
                with channel.connect(guest) as client:
                    install(client, args.output, report, daemon)
                    yield client
            except BaseException as error:
                shutdown_builder(guest, report, error)
                raise
            else:
                shutdown_builder(guest, report)
        require(clean_shutdown(guest.serial), "builder shutdown failure")
    check_volume(disk, args.output/"after.fsck")
    report["builder"] = alpine.read(args.output/"builder/result.json")
    report["bootstrap"] = alpine.read(args.output/"builder/launch.json")["image"]


def build(args, report):
    with provision(args, report) as client:
        run_build(client, args, report)


def export_file(disk, folder, root, path):
    dest = folder / path
    dest.parent.mkdir(parents=True, exist_ok=True)
    with dest.open("xb") as output:
        sp.run(["debugfs", "-R", f"cat {root}/{path}", disk], check=True,
               stdout=output, stderr=sp.PIPE)
    require(dest.stat().st_size > 0, "missing guest artifact " + path)


def extract_linux(disk, output, arch):
    """Bind the three offline files to the hashes captured over SSH."""
    arch = linux_product.GUEST_ARCH[arch]
    folder = output/"linux"
    folder.mkdir(mode=0o700)
    for name in (*linux_product.artifacts(arch), "SHA256SUMS"):
        export_file(disk, folder, f"{WORK}/linux-out/{arch}", name)
    export_file(disk, folder, f"{WORK}/linux-6.12", ".source-sha256")
    require((folder/".source-sha256").read_bytes() == (linux.SHA256 + "\n").encode(),
            "unexpected unpacked Linux revision")
    product = linux_product.verify(folder, arch)
    sums = linux_product.checksums(product)
    log = (output/"build.log").read_bytes()
    require((folder/"SHA256SUMS").read_bytes() == sums and log.endswith(sums)
            and log.startswith((linux.ARCHIVE + ": OK\n").encode()), "Linux build evidence mismatch")
    product.update(source=linux.ARCHIVE, source_sha256=linux.SHA256, log=digest(output/"build.log"))
    return product


def extract(disk, image, arches):
    """Export a fixed list, never the checkout, credentials, keys or whole volume."""
    image.mkdir(mode=0o700)
    def copy(root, path):
        export_file(disk, image, root, path)

    media = SOURCE + "/target/" + image_path(arches)
    for name in ("boot.index", "bindings.json", "slices.json", "glenda.img", "kernel.fatelf"):
        copy(media, name)
    index = alpine.read(image/"boot.index")
    require(set(alpine.read(image/"slices.json")) == set(arches), "unexpected guest slices")
    modules = index["modules"]
    require(len(modules) == 24 and len({m["file"] for m in modules}) == len(modules), "module set")
    for item in modules:
        require(re.fullmatch("m[0-9]{7}[.]fat", item["file"])
                and re.fullmatch("[a-z][a-z0-9-]+", item["name"]), "bad module identity")
        copy(media, item["file"])
    for arch in arches:
        copy(media, alpine.media.PLATFORMS[arch][1])
        root = f"bin/glenda-{arch}-alpine/release/{arch}"
        copy(SOURCE+"/target", root+"/system/kernel.elf")
        for item in modules:
            copy(SOURCE+"/target", f"{root}/kernel/{item['name']}/module.elf")
    return alpine.inspect(image, arches)


def reboot(arch, image, output, product):
    folder = output/arch
    folder.mkdir(mode=0o700)
    disk = folder/"trial.ext4"
    source = TARGET/"alpine"/arch/"system.ext4"
    copy_layer(source, disk)
    with Guest(arch, folder/"boot", disk, image) as guest:
        guest.expect("/ # ", 180)
        _, output = guest.command("uname -m && cat /etc/alpine-release && apk --version")
        require(arch in output.splitlines() and VERSION in output.splitlines()
                and "apk-tools " in output, "guest-built image did not reach Alpine")
        guest.expect("/ # ")
        guest.command("echo rebooted > /var/tmp/selfhost && sync")
        guest.expect("/ # ")
        guest.send("exit 0")
        guest.finish(120)
    alpine.verify_services(bytes(guest.serial), product)
    require(b"GLENDA:ROOT_AUTHORIZED epoch=" in guest.serial and clean_shutdown(guest.serial), "reboot failed")
    check_volume(disk, folder/"reboot.fsck")
    require(sp.check_output(["debugfs", "-R", "cat /var/tmp/selfhost", disk], stderr=sp.PIPE)
            == b"rebooted\n", "reboot sentinel missing")
    record = alpine.read(folder/"boot/launch.json")
    require(record["image"] == product["image"] and record["manifest"] == product["manifest"]
            and record["layer"] == digest(source), "wrong reboot input")
    disk.unlink()
    return dict(status="pass", image=record["image"], serial=digest(folder/"boot/serial.log"), fsck=0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=alpine.SUPPORTED)
    parser.add_argument("--targets", nargs="+", choices=alpine.SUPPORTED, default=list(alpine.THREE))
    parser.add_argument("--commit", required=True, help="full published commit on next")
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--disk", type=Path, required=True, help="private writable volume.py disk")
    parser.add_argument("--output", type=Path, required=True, help="new private report directory under target")
    parser.add_argument("--memory-mib", type=int, default=20480)
    parser.add_argument("--timeout", type=int, default=86400)
    parser.add_argument("--resume", action="store_true", help="resume an interrupted in-guest build at the same revision")
    parser.add_argument("--inputs", type=Path, default=TARGET/"selfhost-inputs",
                        help="external dependency tree originally staged on the guest disk")
    parser.add_argument("--show-ssh", action="store_true", help="print a second terminal command during the build")
    parser.add_argument("--linux", action="store_true", help="run the Linux compilation challenge on a separate volume")
    parser.add_argument("--interrupted", type=Path, metavar="PREVIOUS",
                        help="verify a stopped builder and remove its own stale trial key during --resume")
    args = parser.parse_args()
    if not args.linux and args.arch == "loongarch64" and args.arch not in args.targets:
        parser.error("a LoongArch builder needs an explicit LoongArch target")
    if args.interrupted and not args.resume:
        parser.error("--interrupted requires --resume")
    os.umask(0o077)
    require(not args.linux or args.arch in linux_product.GUEST_ARCH, "unsupported Linux build target")
    args.output = args.output.absolute()
    args.disk = args.disk.resolve(strict=True)
    require(args.output.is_relative_to(TARGET) and args.output == args.output.resolve(), "unsafe output path")
    require(re.fullmatch("[a-f0-9]{40}", args.commit) and len(set(args.targets)) == len(args.targets),
            "invalid revision or duplicate target")
    require(args.disk.is_file() and args.disk.stat().st_mode & 0o077 == 0, "use a private disk")
    if not args.resume:
        remote = sp.check_output(["git", "ls-remote", "--exit-code", REMOTE, "refs/heads/next"],
                                 text=True, timeout=90)
        require(remote.split() == [args.commit, "refs/heads/next"], "publish the selected commit before cloning")
    args.output.mkdir(parents=True, mode=0o700)
    report = dict(remote=REMOTE, commit=args.commit, arch=args.arch, memory_mib=args.memory_mib,
                  resume=args.resume, workload="linux" if args.linux else "glenda", status="failed")
    try:
        if not args.linux:
            fingerprint, count = verify_inputs.validate(
                args.inputs, args.commit, four_targets="loongarch64" in args.targets)
            report.update(input_manifest_sha256=fingerprint, input_files=count)
        build(args, report)
        if args.linux:
            product = extract_linux(args.disk, args.output, args.arch)
            alpine.write(args.output/"product.json", product)
            report["product_sha256"] = digest(args.output/"product.json")
        else:
            image = args.output/"media"
            product = extract(args.disk, image, args.targets)
            require(report["image"] == product["image"] != report["bootstrap"], "image provenance mismatch")
            alpine.write(args.output/"product.json", product)
            report["product_sha256"] = digest(args.output/"product.json")
            report["reboot"] = {}
            for arch in args.targets:
                report["reboot"][arch] = reboot(arch, image, args.output, product)
                print("Rebooted guest-built Glenda", arch, flush=True)
        report["status"] = "pass"
    finally:
        alpine.write(args.output/"report.json", report)
        record_interruption(args.output, args.disk, report)
    print(report["status"], args.output/"report.json", flush=True)


if __name__ == "__main__":
    main()
