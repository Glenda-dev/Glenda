#!/usr/bin/env python3
"""N2 live Alpine HTTPS acceptance on a fresh Glenda guest disk."""
import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import ssl
import subprocess
import sys
import tarfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from console import Guest, IMAGE, TRACE, digest, require
from network.disks import prepare_layer
from wire.build import build
from wire.link import Link
from wire.observe import HOST, observe

DB = "/lib/apk/db/installed"
BIN = "/usr/bin/openssl"
REPOS = [f"https://{HOST}/v3.25/{name}" for name in ("main", "community")]


def read(disk, path):
    return subprocess.check_output(["debugfs", "-R", "cat " + path, disk], stderr=subprocess.PIPE)


def cache(disk):
    listing = subprocess.check_output(["debugfs", "-R", "ls -p /var/cache/apk", disk],
                                      stderr=subprocess.PIPE).decode()
    names = [line.split("/")[5] for line in listing.splitlines() if line.startswith("/")]
    require("." in names and ".." in names, "cannot read cache")
    return sorted(name for name in names if name not in ("", ".", ".."))


def command(guest, text, status=0, timeout=120):
    guest.expect("/ # ", timeout=90)
    start = time.monotonic_ns()
    code, output = guest.command(text, status=None, timeout=timeout)
    end = time.monotonic_ns()
    with (guest.directory / "commands.jsonl").open("a") as log:
        print(json.dumps(dict(command=text, exit=code, output=output, start_ns=start, end_ns=end)),
              file=log)
    require(status is None or code == status, f'{text} exited {code} in {guest.directory}')
    return output


def finish(guest):
    command(guest, "sync")
    guest.expect("/ # ")
    guest.send("exit 0")
    guest.finish()
    require(b"GLENDA:FLUSH status=0" in guest.serial, "missing successful guest flush")


def hashes(guest, paths):
    output = command(guest, "sha256sum " + " ".join(paths))
    result = {}
    for path in paths:
        found = re.search(r"(?m)^([0-9a-f]{64})\s+" + re.escape(path) + r"$", output)
        require(found, f"guest checksum missing for {path}")
        result[path] = found.group(1)
    return result


def clock(guest):
    before = int(time.time())
    result = command(guest, "date -u +%s")
    after = int(time.time())
    return checked_clock(result, before, after)


def checked_clock(result, before, after):
    found = re.search(r"(?m)^(\d{10})$", result)
    require(found and before <= after and before - 5 <= int(found.group()) <= after + 5,
            "guest UTC wall clock")
    return dict(guest=int(found.group()), host_before=before, host_after=after)


def probe(guest, mode, source, error):
    output = command(guest, "/wire " + mode)
    match = re.search(r"wire getaddrinfo=(\S+) peer=([.0-9]+) port=443 source=(\d+) "
                      r"connect=-1 errno=(\d+) elapsed_ms=(\d+)", output)
    require(match and match[1] == HOST and int(match[3]) == source and int(match[4]) == error,
            "missing musl connect failure")
    elapsed = int(match[5])
    require(elapsed >= 29000 if error == 110 else elapsed < 5000, "connect duration")
    return dict(host=HOST, peer=match[2], source=source, errno=error, elapsed_ms=elapsed)


def checked_indexes(arch, update):
    indexes = [f"{repo}/{arch}/APKINDEX.tar.gz" for repo in REPOS]
    require(all(url in update for url in indexes) and "distinct packages available" in update
            and "WARNING" not in update and "ERROR" not in update, "missing official apk indexes")
    return indexes


def install(guest, arch):
    # apk truncates its progress URL to the terminal width. Preserve the
    # full community index URL for the existing byte-for-byte replay check.
    if arch == "loongarch64":
        command(guest, "stty cols 132")
    indexes = checked_indexes(arch, command(guest, "apk update", timeout=300))
    check = command(guest, "apk verify /var/cache/apk/APKINDEX.*.tar.gz")
    require(check.count(": OK") == 2, "missing verified indexes")
    add = command(guest, "apk add openssl", timeout=300)
    version = re.search(r"Installing openssl \(([0-9a-z.+_-]+-r\d+)\)", add)
    require(version and "OK:" in add and "ERROR" not in add, "apk install failed")
    version = version[1]
    path = f"/root/openssl-{version}.apk"
    command(guest, "apk fetch -o /root openssl")
    verified = command(guest, "apk verify " + path)
    require(path + ": OK" in verified, "missing verified package")
    return dict(indexes=indexes, version=version, archive=path, verify=verified,
                signed_indexes=check, update_exit=0, add_exit=0)


CACHE = "/var/cache/apk/"
INDEX = r"APKINDEX\.[a-f0-9]{8}\.tar\.gz"


def verified_paths(package):
    version = package["version"]
    require(re.fullmatch(r"[0-9]+(?:\.[0-9]+){1,2}-r[0-9]+", version), "bad OpenSSL release")
    apk = f"/root/openssl-{version}.apk"
    require(package["archive"] == apk and apk + ": OK" in package["verify"].splitlines(),
            "unverified archive path")
    indexes = sorted(re.findall(r"(?m)^(" + CACHE + INDEX + r"): OK$", package["signed_indexes"]))
    require(len(indexes) == len(set(indexes)) == 2, "expected two verified cache paths")
    return [apk, *indexes]


def archive_contents(raw, index):
    """Inspect regular members only. Guest apk verify supplies signature authentication."""
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as archive:
        members = {}
        for item in archive:
            require(item.name not in members, "duplicate archive entry")
            members[item.name] = item
        signatures = [name for name in members if re.fullmatch(
            r"\.SIGN\.RSA(?:256|512)?\.[A-Za-z0-9@._+-]+\.rsa\.pub", name)]
        require(signatures, "missing Alpine signature entry")
        required = ["APKINDEX"] if index else [".PKGINFO", BIN.lstrip("/")]
        for name in signatures + required:
            item = members[name]
            require(item.isfile() and 0 < item.size <= 128 << 20, "invalid archive member")
        if not index:
            require(members[required[1]].mode & 0o111, "non-executable OpenSSL")
        return [archive.extractfile(members[name]).read() for name in required]


def verify_payload(raw, arch, package, run):
    info, binary = archive_contents(raw, False)
    fields = info.decode().splitlines()
    require(all(line in fields for line in ("pkgname = openssl", "pkgver = " + package["version"],
                                            "arch = " + arch)), "OpenSSL metadata mismatch")
    require(hashlib.sha256(binary).hexdigest() == run["hashes"][BIN],
            "installed OpenSSL differs from the independently verified package")


def retained(package, run):
    return {"version": package["version"], "files": {
        path: {"path": "artifacts/" + Path(path).name, "sha256": run["hashes"][path]}
        for path in verified_paths(package)}}


def audit_artifacts(directory, evidence):
    """Read-only verification from the N2 folder and parsed n2.json."""
    package, run = evidence["package"], evidence["execution"]
    expected = retained(package, run)
    require(evidence["artifacts"] == expected and run == evidence["reboot_execution"],
            "retained file list or reboot changed")
    folder = Path(directory) / "artifacts"
    require(folder.is_dir() and not folder.is_symlink()
            and {p.name for p in folder.iterdir()} == {Path(p).name for p in expected["files"]},
            "unexpected artifact directory")
    indexes = {}
    found = False
    for path, record in expected["files"].items():
        source = Path(directory) / record["path"]
        require(source.is_file() and not source.is_symlink(), "not a regular artifact")
        raw = source.read_bytes()
        require(hashlib.sha256(raw).hexdigest() == record["sha256"], "artifact digest mismatch")
        if path == package["archive"]:
            verify_payload(raw, evidence["arch"], package, run)
        else:
            indexes[source.name] = record["sha256"]
            contents, = archive_contents(raw, True)
            entry = f"\nP:openssl\nV:{package['version']}\nA:{evidence['arch']}\n".encode()
            found |= entry in contents
    require(found and indexes == evidence["installed"]["indexes"] == evidence["final"]["indexes"],
            "OpenSSL missing from signed indexes or cache changed")
    return expected


def execution(guest, package):
    version = package["version"]
    command(guest, "apk info -e openssl")
    command(guest, "test -x " + BIN)
    result = command(guest, BIN + " version")
    line = re.search(r"(?m)^OpenSSL (\S+) .*", result)
    require(line and line[1] == version.split("-r")[0], "OpenSSL version mismatch")
    return dict(exit=0, output=line.group(), hashes=hashes(guest, [DB, BIN, *verified_paths(package)]))


def tls(guest):
    output = command(guest, f"openssl s_client -connect {HOST}:443 -servername {HOST} "
                     f"-verify_hostname {HOST} -verify_return_error -showcerts </dev/null")
    chain = re.findall(r"-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----", output, re.S)
    depths = re.findall(r"(?m)^depth=\d+ .+", output)
    negotiated = re.search(r"(?m)^New, TLSv1\.[23], Cipher is .+", output)
    require(len(chain) >= 2 and len(depths) >= 2 and negotiated and "Verification: OK" in output
            and "Verify return code: 0 (ok)" in output and "Verified peername: " + HOST in output,
            "unverified TLS peer")
    (guest.directory / "chain.pem").write_text("\n".join(chain) + "\n")
    return dict(verified_hostname=HOST, exit=0, negotiated=negotiated.group(), chain=depths,
                sha256=[hashlib.sha256(ssl.PEM_cert_to_DER_cert(pem)).hexdigest() for pem in chain])


def inspect(disk, directory, arch, package, run, *, export=False):
    fsck = subprocess.check_output(["e2fsck", "-fn", disk], stderr=subprocess.STDOUT)
    (directory / "fsck.log").write_bytes(fsck)
    artifacts = retained(package, run)["files"]
    if export:
        (directory.parent / "artifacts").mkdir(mode=0o700)
    for path, expected in run["hashes"].items():
        raw = read(disk, path)
        require(hashlib.sha256(raw).hexdigest() == expected, "disk mismatch " + path)
        if path == package["archive"]:
            verify_payload(raw, arch, package, run)
        if export and path in artifacts:
            with (directory.parent / artifacts[path]["path"]).open("xb") as output:
                output.write(raw)
    db = read(disk, DB).decode()
    records = [record for record in db.split("\n\n") if "P:openssl" in record.splitlines()]
    require(len(records) == 1 and "V:" + package["version"] in records[0].splitlines()
            and "A:" + arch in records[0].splitlines() and "F:usr/bin\nR:openssl\n" in records[0],
            "installed record mismatch")
    names = cache(disk)
    require(names == [Path(p).name for p in verified_paths(package)[1:]], "index cache mismatch")
    return dict(installed=records[0], executable_matches_archive=True, fsck_exit=0, disk=digest(disk),
                indexes={n: run["hashes"][CACHE + n] for n in names})


def correlate(directory, wire):
    """Connect the two pcap views to command intervals on the host monotonic clock."""
    commands = [json.loads(line) for line in (directory / "commands.jsonl").read_text().splitlines()]
    syns = [json.loads(line) for line in (directory / "syn.jsonl").read_text().splitlines()]
    seen = set()
    for flow in [wire["timeout"], *wire["transfers"]]:
        events = [syn for syn in syns if (syn["source"], syn["ip"], syn["seq"])
                  == (flow["source"], flow["peer"], flow["seq"])]
        require(len(events) == len(flow["syn_us"]), "SYN count differs across observations")
        matches = [cmd["command"] for cmd in commands if
                   cmd["start_ns"] <= events[0]["monotonic_ns"] <=
                   events[-1]["monotonic_ns"] <= cmd["end_ns"]]
        require(len(matches) == 1, "ambiguous TLS command")
        flow["command"] = matches[0]
        seen.add(matches[0])
    require(wire["timeout"]["command"] == "/wire timeout" and
            wire["recovered"]["command"] == "apk update" and
            {"apk add openssl", "apk fetch -o /root openssl"} <= seen and
            any(cmd.startswith("openssl s_client ") for cmd in seen), "missing live transfer")


def audit_metadata(directory, evidence, wire):
    commands = [json.loads(line) for line in (directory / "commands.jsonl").read_text().splitlines()]
    def output(text):
        entry, = [c for c in commands if c["command"] == text]
        require(entry["exit"] == 0, "command failed")
        return entry["output"]

    utc = evidence["clock"]
    require(utc == checked_clock(output("date -u +%s"), utc["host_before"], utc["host_after"]),
            "inconsistent guest clock")
    require(evidence["package"]["indexes"] == checked_indexes(evidence["arch"], output("apk update")),
            "inconsistent repository indexes")
    require(wire["timeout"]["peer"] == evidence["timeout"]["peer"] and
            any(evidence["no_route"]["peer"] in answer["peers"] for answer in wire["dns"]),
            "musl and wire peers disagree")


def check(arch, directory, image=IMAGE, offline=True):
    """offline controls build inputs only. The guest must reach the real CDN."""
    directory, image = Path(directory).absolute(), Path(image).absolute()
    directory.mkdir(mode=0o700, parents=True)
    disk = directory / "system.ext4"
    trace = directory / "trace"
    trace.write_text("all\n")
    layer = prepare_layer(arch, disk, None, {"/wire": build(arch, offline), "/etc/glenda.trace": trace})
    require(not cache(disk) and b"\nP:openssl\n" not in read(disk, DB), "unclean baseline")
    require(read(disk, "/etc/apk/repositories").decode().splitlines() == REPOS
            and read(disk, "/etc/resolv.conf") == b"nameserver 10.0.2.3\n"
            and HOST.encode() not in read(disk, "/etc/hosts").lower(), "repository configuration")
    evidence = dict(arch=arch, suite="N2", layer=layer, clean_cache=True, repositories=REPOS)
    first = directory / "install"
    with Guest(arch, first, disk, image, link=Link(first, arch)) as guest:
        command(guest, "apk info -e openssl", 1)
        command(guest, "test ! -e " + BIN)
        evidence["absent_package"] = "openssl"
        evidence["before"] = hashes(guest, [DB])
        evidence["clock"] = clock(guest)
        command(guest, "route del default gw 10.0.2.2")
        evidence["no_route"] = probe(guest, "unreachable", 48000, 101)
        command(guest, "route add default gw 10.0.2.2")
        evidence["timeout"] = probe(guest, "timeout", 48001, 110)
        package = evidence["package"] = install(guest, arch)
        run = evidence["execution"] = execution(guest, package)
        require(run["hashes"][DB] != evidence["before"][DB], "database unchanged")
        evidence["tls"] = tls(guest)
        finish(guest)
    wire = evidence["wire"] = observe(first)
    correlate(first, wire)
    audit_metadata(first, evidence, wire)
    results = [int(m[5], 16) for m in TRACE.finditer(guest.serial) if m[2] == (b"42" if arch == "x86_64" else b"203")]
    require(2**64-101 in results and 2**64-110 in results, "missing connect syscall errors")
    evidence["connect"] = [r - 2**64 if r >= 2**63 else r for r in results]
    installed = evidence["installed"] = inspect(disk, first, arch, package, run, export=True)
    evidence["artifacts"] = retained(package, run)
    second = directory / "reboot"
    with Guest(arch, second, disk, image) as guest:
        evidence["reboot_execution"] = execution(guest, package)
        require(evidence["reboot_execution"] == run, "reboot changed package")
        finish(guest)
    evidence["final"] = inspect(disk, second, arch, package, run)
    audit_artifacts(directory, evidence)
    launches = [json.loads((path / "launch.json").read_text()) for path in (first, second)]
    require(launches[0]["layer"] == layer["initial_sha256"] and launches[1]["layer"] == installed["disk"]
            and launches[0]["image"] == launches[1]["image"], "guest identity mismatch")
    evidence.update(image=launches[0]["image"], manifest=launches[0]["manifest"], passed=True)
    (directory / "n2.json").write_text(json.dumps(evidence, indent=2) + "\n")
    return evidence


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=["aarch64", "riscv64", "x86_64", "loongarch64"])
    parser.add_argument("directory", type=Path)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    print(check(args.arch, args.directory, args.image, args.offline)["package"]["version"])
