"""Cut power after an acknowledged mounted checkpoint, then reboot its disk."""

import argparse
import json
from pathlib import Path
import secrets
import signal
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
from console import Guest, IMAGE, TARGET, copy_layer, digest, require
from recovery import inspect
from media import media_arches


def read(directory, name):
    return json.loads((directory / name).read_bytes())


def check(arch, directory, image):
    directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    base = TARGET / "alpine" / arch
    source = base / "system.ext4"
    original = read(base, "system/manifest.json")["initial_sha256"]
    require(digest(source) == original, "changed system root")
    token = "sync_" + secrets.token_hex(16)
    with tempfile.TemporaryDirectory(dir=directory) as tmp:
        disk = Path(tmp) / "root.ext4"
        copy_layer(source, disk)
        before = inspect(disk)
        with Guest(arch, directory/"A", disk, image) as guest:
            guest.expect("/ # ")
            guest.command(f"echo {token} > /var/tmp/acknowledged")
            _, output = guest.command("sync")
            require("GLENDA:COMMIT " in output and "GLENDA:FLUSH status=0" in output,
                    "checkpoint was not acknowledged")
            guest.proc.kill()
            require(guest.proc.wait(timeout=10) == -signal.SIGKILL, "guest did not lose power")
        interrupted = digest(disk)
        crash = inspect(disk, mounted=True)
        require(crash["sequence"] != before["sequence"] and
                crash["home_sha256"] != before["home_sha256"], "no durable checkpoint")
        with Guest(arch, directory/"B", disk, image) as guest:
            guest.expect("/ # ")
            _, output = guest.command("cat /var/tmp/acknowledged")
            require(token in output.splitlines(), "lost acknowledged write")
            guest.send("exit 0")
            guest.finish()
        after = inspect(disk)
        with (directory/"fsck.log").open("xb") as log:
            sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True)
        first, second = (read(directory/name, "launch.json") for name in ("A", "B"))
        killed, exited = (read(directory/name, "result.json") for name in ("A", "B"))
        require(first["layer"] == original == digest(source)
                and killed["layer"] == interrupted == second["layer"]
                and exited["layer"] == digest(disk) and exited["returncode"] == 0
                and first["image"] == second["image"] == digest(image/"glenda.img")
                and first["manifest"] == second["manifest"] == digest(image/"boot.index"),
                "wrong boot or disk identity")
        result = dict(arch=arch, token=token, image=first["image"], initial=original,
                      interrupted=interrupted, final=exited["layer"], before=before,
                      mounted=crash, recovered=after, fsck=0)
        (directory/"mounted.json").write_text(json.dumps(result, indent=2) + "\n")
    print(arch, "acknowledged checkpoint recovered", directory, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--arch", help="boot only this ISA after validating the shared image")
    args = parser.parse_args()
    for target in media_arches(args.image, args.arch):
        check(target, args.output.resolve()/target, args.image.resolve())
