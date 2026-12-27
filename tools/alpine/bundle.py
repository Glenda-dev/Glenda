#!/usr/bin/env python3
"""Pack a private, reproducible local trial archive from a completed acceptance batch."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
from try_glenda import check, read, sha, summaries

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "target"


def pack(batch, image, roots, output, ssh_mirror=None):
    main = summaries(batch)
    path = batch/"main/product.json"
    check(sha(path) == main["product_sha256"], "different audited product")
    product = read(path)
    check(sha(image/"glenda.img") == product["image"] == main["image"]
          and sha(image/"boot.index") == product["manifest"] == main["manifest"],
          "wrong universal disk")
    name = f"glenda-alpine-{main['alpine']}-{main['image'][:12]}"
    check(name == Path(name).name, "invalid archive name")
    archive = name + ".tar.zst"
    output.mkdir(mode=0o700, parents=True, exist_ok=True)
    names = (name, archive, archive + ".sha256")
    check(all(not os.path.lexists(output/n) for n in names), "trial bundle already exists")
    with tempfile.TemporaryDirectory(dir=output) as td:
        stage = Path(td)
        dest = stage/name
        dest.mkdir(mode=0o700)
        for label in ("main-public.json", "supplement-public.json"):
            shutil.copyfile(batch/label, dest/label)
        check(summaries(dest) == main, "acceptance changed during packaging")
        shutil.copyfile(ROOT/"tests/boot/qemu_platform.py", dest/"qemu_platform.py")
        shutil.copyfile(Path(__file__).with_name("try_glenda.py"), dest/"run.py")
        shutil.copyfile(Path(__file__).with_name("prepare_launch.py"), dest/"prepare_launch.py")
        firmware = {}
        files = [(image/"glenda.img", "glenda.img", main["image"])]
        for arch, result in main["results"].items():
            row = product["products"][arch]
            firmware[arch] = {k: row[k] for k in ("firmware", "variables", "emulator")}
            files.append((roots/arch/"system.ext4", arch+".ext4", result["root"]))
        for source, target, expected in files:
            check(source.is_file() and not source.is_symlink(), "invalid source " + target)
            if target.endswith(".ext4"):
                check(source.stat().st_mode & 0o777 == 0o400, "unsealed root " + target)
            sp.run(["cp", "--sparse=always", "--reflink=auto", source, dest/target], check=True)
            (dest/target).chmod(0o400)
            check(sha(dest/target) == expected, "changed disk " + target)
        (dest/"firmware.json").write_text(json.dumps(firmware, indent=2, sort_keys=True)+"\n")
        loong_help = ""
        if "loongarch64" in firmware:
            script = "prepare-loongarch64-uefi.sh"
            shutil.copyfile(ROOT/"tools"/script, dest/script)
            loong_help = """
If your system lacks LoongArch64 UEFI, run `bash prepare-loongarch64-uefi.sh`
once here after checking SHA256SUMS. It downloads and verifies the pinned
firmware package and extracts two files under firmware/loongarch64. You may
also pass the path of the matching .deb to prepare the pair offline.
"""
        ssh_help = ""
        if ssh_mirror is not None:
            from ssh_session import include_packages
            shutil.copyfile(Path(__file__).with_name("ssh_session.py"), dest/"ssh_session.py")
            for arch in firmware:
                include_packages(ssh_mirror, dest/"ssh", arch)
            ssh_help = """
For SSH install the OpenSSH client (including ssh-keygen) and e2fsprogs
(debugfs, e2fsck) on the host. Each launch verifies and installs the bundled
Dropbear packages offline in a disposable root. Keys last for one session.
Only a random port on 127.0.0.1 is forwarded. Run e.g.

    python3 run.py aarch64 --ssh
    python3 run.py aarch64 --ssh-command 'uname -m'
"""
        commands = "\n".join(f"python3 run.py {arch}" for arch in sorted(firmware))
        (dest/"README.md").write_text(f"""# Glenda with Alpine {main['alpine']}

Keep this directory private. The disks include test account password hashes.
Run one architecture at a time. The VM has outbound QEMU user networking.
Each launch defaults to four virtual CPUs. Append `--cpus 1`, `--cpus 2`,
`--cpus 4` or `--cpus 8` to select a different count, including with SSH.
The archived audit covers the bundled disks and its original test settings.
The default boots Alpine init and OpenRC. Log in as root using the fresh
password in the private file named at startup. Read it in another terminal.
Use `poweroff` to shut down. Each invocation discards the password file,
writable layer and private UEFI variables. For an unauthenticated diagnostic
root shell use `--shell` and type `exit 0` to shut down.

Use Linux with Python 3.11+, OpenSSL, e2fsprogs (debugfs, e2fsck), QEMU system emulation, EDK II and OpenSBI for RV64.
Set GLENDA_EDK2 to the directory containing per-platform firmware. For AMD64
you can set GLENDA_OVMF_CODE and GLENDA_OVMF_VARS to matching 4 MiB OVMF files.
GLENDA_X86_ACCEL defaults to tcg. Use kvm on an enabled AMD64 host.
{loong_help}
```sh
sha256sum -c SHA256SUMS
{commands}
```

{ssh_help}
The included public summaries cover {main['boot_count']} main boots and
{10*len(firmware)} supplemental boots. Check the outer archive checksum
against a trusted copy before extracting or executing any code.
""")
        sums = "".join(f"{sha(p)}  {p.relative_to(dest)}\n" for p in sorted(dest.rglob("*")) if p.is_file())
        (dest/"SHA256SUMS").write_text(sums)
        sp.run(["tar", "--sort=name", "--mtime=@0", "--numeric-owner", "--owner=0", "--group=0",
                "--zstd", "-cf", archive, name], cwd=stage, check=True)
        (stage/names[2]).write_text(f"{sha(stage/archive)}  {archive}\n")
        for n in names:
            (stage/n).rename(output/n)
    return output/archive


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("batch", type=Path)
    parser.add_argument("--image", type=Path, default=TARGET/"image/glenda-alpine/release/universal")
    parser.add_argument("--roots", type=Path, default=TARGET/"alpine")
    parser.add_argument("--ssh-mirror", type=Path, help="include signed offline Dropbear packages")
    parser.add_argument("--output", type=Path, default=TARGET/"bundles")
    os.umask(0o077)
    print(pack(**vars(parser.parse_args())))
