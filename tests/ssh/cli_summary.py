#!/usr/bin/env python3
"""Export bounded facts from checkout.py and large_ssh.py reports, without booting."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/alpine"))
from mirrors import guest_repository

ARCHES = ("aarch64", "riscv64", "x86_64")
SIZES = (4, 6, 8)
SERVERS = {"dropbear": ("dropbear", "2026.95-r0"), "openssh": ("openssh-server", "10.6_p2-r0")}
MODES = {"binary": "65537 binary bytes, stderr and status passed", "terminal": "PTY passed",
         "hangup": "SIGHUP restored terminal and removed temporary volume"}
CLEANUP = ("guest_key_removed", "guest_authorization_removed", "host_key_directory_removed",
           "temporary_volume_removed")
PHASES = ("persist", "snapshot", "interrupt", "replacement", "refuse")
MESSAGES = ("persistent offline installation passed", "SIGTERM restored terminal and retired authorization",
            "terminal and snapshot passed", "protected replacement on logout", "SSH refusal and cleanup passed")
# Only these exact historical report, stage, driver and five fsck log sets
# predate the fsck_sha256 field. A stripped future report must never qualify.
LEGACY = {
    "aarch64": "650706bd5c20fc8897f3ba6c4d304a1a56431a0e322c8dcf090562cd94e320de",
    "riscv64": "f54d44ca8bffee2d83d31bf6531f13573c1184accabeee122daad2b18176fbfc",
    "x86_64": "0163524cf5c03ea17e89f3e7d0bb828e3a5e53ceb0297d449b0a5b3f66fd8eb9",
}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unique(pairs):
    require(len(dict(pairs)) == len(pairs), "duplicate field")
    return dict(pairs)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def evidence(root, path):
    require(path.resolve() == path and path.is_relative_to(root) and path.is_file(), "redirected evidence")
    return path.read_bytes()


def sha(data):
    return hashlib.sha256(data).hexdigest()


def exact(actual, expected):
    require(json.dumps(actual, sort_keys=True) == json.dumps(expected, sort_keys=True), "unexpected report")


def cli_case(root, arch, server, mode, image, manifest, source):
    directory = root / mode / server / arch
    require({p.name for p in directory.iterdir()} == {"report.json"}, "unexpected session files")
    raw = evidence(root, directory / "report.json")
    log = evidence(root, root / f"{mode}-{server}-{arch}.log")
    data = json.loads(raw, object_pairs_hook=unique)
    package, version = SERVERS[server]
    require(log == f"{arch} {server} {version} {MODES[mode]}\n".encode(), "missing driver confirmation")
    endpoint = data.pop("port")
    require(type(endpoint) is int and 0 < endpoint < 65536, "invalid listener")
    expected = dict(arch=arch, server=server, package=package, version=version, image=image, manifest=manifest,
                    source=source, bind="127.0.0.1", offline=server == "dropbear", enosys=[])
    public = dict(report_sha256=sha(raw), driver_sha256=sha(log))
    if server == "openssh":
        repository = guest_repository()
        if repository != guest_repository("official"):
            expected["repository"] = public["repository"] = repository
    if mode == "hangup":
        expected.update(status="fail")
        public.update(status="fail", expected_signal="SIGHUP", driver_expected_exit=130,
                      terminal_restored=True, temporary_volume_removed=True)
    else:
        code = 37 if mode == "binary" else 23
        expected.update(status="pass", remote_exit=code, fsck=0, cleanup=dict.fromkeys(CLEANUP, True))
        public.update(status="pass", remote_exit=code, fsck=0, cleanup_verified_by_driver=True)
    exact(data, expected)
    return public


def fsck(raw, arch, size):
    lines = raw.decode().splitlines()
    require(len(lines) == 7 and re.fullmatch(r"e2fsck [0-9.]+ \([^)]+\)", lines[0])
            and lines[1:6] == ["Pass 1: Checking inodes, blocks, and sizes",
                               "Pass 2: Checking directory structure", "Pass 3: Checking directory connectivity",
                               "Pass 4: Checking reference counts", "Pass 5: Checking group summary information"]
            and re.fullmatch(rf"alp-{arch}: [1-9]\d*/{size*65536} files \(\d+\.\d+% non-contiguous\), "
                             rf"[1-9]\d*/{size*262144} blocks", lines[6]), "wrong filesystem check")
    return sha(raw)


def large_case(root, arch, image, size):
    directory = root / arch
    require({p.name for p in directory.iterdir()} ==
            {"report.json", "stage.log", *(f"{p}.fsck" for p in PHASES)}, "unexpected large-volume files")
    raw, stage, log = (evidence(root, p) for p in
                       (directory / "report.json", directory / "stage.log", root / f"{arch}.log"))
    require(log == "".join(f"{arch} {m}\n" for m in MESSAGES).encode(), "large-volume driver failure")
    require(stage.endswith(f"{arch} {size} GiB staged fsck passed\n".encode())
            and stage.count(b"gpgv: Good signature") == 1 and b"dropbear=2026.95-r0" in stage
            and not re.search(rb"ERROR|WARNING|FAILED|Traceback", stage), "volume staging failure")
    checks = {k: fsck(evidence(root, directory / f"{k}.fsck"), arch, size) for k in PHASES}
    data = json.loads(raw, object_pairs_hook=unique)
    bound = "fsck_sha256" in data
    if bound:
        exact(data.pop("fsck_sha256"), checks)
    else:
        hashes = [sha(raw), sha(stage), sha(log), *checks.values()]
        require(size == 4 and sha(bytes.fromhex("".join(hashes))) == LEGACY[arch], "unbound filesystem checks")
    for k in ("persisted", "snapshot"):
        require(re.fullmatch("[0-9a-f]{64}", data[k]), "invalid content digest")
    expected = dict(arch=arch, image=image, memory_mib=(4+2*size)*1024, disk_bytes=size << 30,
                    bytes=65537, persisted=data["persisted"], snapshot=data["snapshot"],
                    command_exit=37, shell_exit=23, interrupted_exit=130, replacement_exit=255,
                    refused_exit=255, fsck=5)
    exact(data, expected)
    return dict(**expected, report_sha256=sha(raw), driver_sha256=sha(log), stage_sha256=sha(stage),
                fsck_sha256=checks, fsck_hashes_in_original_report=bound)


def volume_sizes(size=None, sizes=None):
    if sizes is None:
        size = 4 if size is None else size
        require(type(size) is int and size in SIZES, "invalid size")
        return dict.fromkeys(ARCHES, size)
    require(size is None, "choose either --size or --sizes")
    result = {}
    for spec in sizes:
        arch, _, value = spec.partition("=")
        require(arch in ARCHES and arch not in result and value in map(str, SIZES),
                "expected each architecture once with a size of 4, 6 or 8 GiB")
        result[arch] = int(value)
    require(set(result) == set(ARCHES), "missing architecture size")
    return result


def summary(cli, large, image, revision, size=None, sizes=None):
    require(re.fullmatch("[0-9a-f]{40}", revision), "invalid revision")
    expected_sizes = volume_sizes(size, sizes)
    cli, large = cli.resolve(strict=True), large.resolve(strict=True)
    media, manifest = digest(image / "glenda.img"), digest(image / "boot.index")
    roots = Path(__file__).resolve().parents[2] / "target/alpine"
    wanted = {f"{mode}-{server}-{arch}.log" for mode in MODES for server in SERVERS for arch in ARCHES}
    scratch = cli / "scratch"
    if scratch.exists():
        require(not scratch.is_symlink() and not any(scratch.iterdir()), "nonempty scratch")
        wanted.add("scratch")
    require({p.name for p in cli.iterdir()} == wanted | MODES.keys()
            and {p.name for p in large.iterdir()} == set(ARCHES) | {a+".log" for a in ARCHES},
            "unexpected matrix")
    for mode in MODES:
        require({p.name for p in (cli / mode).iterdir()} == SERVERS.keys() and
                all({p.name for p in (cli / mode / s).iterdir()} == set(ARCHES) for s in SERVERS),
                "unexpected CLI runs")
    runs = {}
    for arch in ARCHES:
        source = digest(roots / arch / "system.ext4")
        sessions = {s: {m: cli_case(cli, arch, s, m, media, manifest, source) for m in MODES} for s in SERVERS}
        runs[arch] = dict(source_sha256=source, cli=sessions, large=large_case(large, arch, media, expected_sizes[arch]))
    require(len({r["large"]["fsck_hashes_in_original_report"] for r in runs.values()}) == 1
            and all(len({r["large"][k] for r in runs.values()}) == 3 for k in ("persisted", "snapshot")),
            "mixed or repeated large-volume runs")
    return dict(revision=revision, image_sha256=media, manifest_sha256=manifest,
                scope="Retained reports and driver logs only. Deleted volumes were not reread.",
                hangup="Expected launcher failure on SIGHUP. No remote exit or successful shutdown claim.",
                large_binding="The large-volume reports record the image only. The CLI reports also bind the manifest.",
                binary_bytes=65537, separate_stderr=True, versions={s: v for s, (_, v) in SERVERS.items()}, runs=runs)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("cli", "large", "image"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--revision", required=True)
    volumes = parser.add_mutually_exclusive_group()
    volumes.add_argument("--size", type=int, choices=SIZES, help="GiB for all architectures (default 4)")
    volumes.add_argument("--sizes", action="extend", nargs=len(ARCHES), metavar="ARCH=GiB",
                         help="expected size per architecture, e.g. aarch64=4 riscv64=6 x86_64=8")
    try:
        print(json.dumps(summary(**vars(parser.parse_args())), indent=2))
    except (ValueError, KeyError, OSError, TypeError, AttributeError):
        sys.exit("SSH evidence rejected")
