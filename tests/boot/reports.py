"""Bind the guest reports to the exact shared disks, logs and root data."""

import hashlib
import json

from media import TARGET, USER_CALL, USER_SHORT, check_amd64_aps, check_remote_calls, media_arches


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify(arch, profile, image):
    directory = TARGET / "reports" / f"glenda-{arch}-uefi" / profile / arch
    log = directory / "boot.log"
    report = json.loads((directory / "boot.json").read_bytes())
    root = TARGET / "alpine" / arch / "base.ext4"
    with root.open("rb") as disk:
        block = hashlib.sha256(disk.read(4096)).hexdigest()
    expected = {
        "isa": arch,
        "cpus": 4,
        "result": "boot-passed",
        "esp_sha256": image,
        "serial_sha256": sha256(log),
        "attached_alpine_base": sha256(root),
        "verified_block_sha256": block,
    }
    for key, value in expected.items():
        if report.get(key) != value:
            raise ValueError(f"{directory} has a missing or stale {key}")
    lines = log.read_text(errors="replace").splitlines()
    check_remote_calls(lines, expected["cpus"], log)
    if arch == "x86_64":
        check_amd64_aps(lines, expected["cpus"], log)
    required = ["GLENDA:MODULE execution", "GLENDA:UNLOAD execution",
                "GLENDA:MODULE virtio-blk", f"GLENDA:BLOCK_READ {block}",
                "GLENDA:UNLOAD virtio-blk", USER_CALL, USER_SHORT, "GLENDA:USER_REPLY",
                "GLENDA:USER_CANCEL", "GLENDA:PASS"]
    if [line for line in lines if line in required] != required:
        raise ValueError(f"{log} does not show one complete guest run")
    print(f"{arch} {profile} verified ESP {image} and block {block}")
    return expected


def main():
    results = {}
    expected = None
    for profile in ("debug", "release"):
        directory = TARGET / "image/glenda-uefi" / profile / "universal"
        arches = media_arches(directory)
        if expected is not None and arches != expected:
            raise ValueError("debug and release images cover different architectures")
        expected = arches
        image = sha256(directory / "glenda.img")
        results[profile] = [verify(arch, profile, image) for arch in arches]
    summary = TARGET / "reports" / "boot-matrix.json"
    temporary = summary.with_suffix(".tmp")
    temporary.write_text(json.dumps(results, indent=2) + "\n")
    temporary.replace(summary)
    print(summary)


if __name__ == "__main__":
    main()
