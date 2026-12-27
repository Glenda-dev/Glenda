#!/usr/bin/env python3
"""Read-only verification of a full multi-ISA Alpine run. Pin --sha256 from a
trusted channel to authenticate acceptance.json. Only the summary is public.
Requires Python 3.11+ and libpcap. Retained writable disks are optional.
"""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
import accept
import prepare_base
import rootfs
from accept import ARCHES, TESTS, BOOT_COUNT, digest, read, external, local, faults, TRACE

GATES = dict.fromkeys(("A1", "A2", "A3", "B1", "B2"), "pass")
FULL_TRACE = dict(sha256=hashlib.sha256(b"all\n").hexdigest(), mode="0644", uid=0, gid=0)


class Invalid(ValueError):
    """Only fixed diagnostics are safe to print from an untrusted report."""


def check(value, message):
    if not value:
        raise Invalid(message)


def sha(value):
    check(re.fullmatch("[a-f0-9]{64}", value), "invalid SHA-256")
    return value


def version(value):
    check(re.fullmatch(r"[0-9]+(?:\.[0-9]+){1,2}(?:-r[0-9]+)?", value), "invalid version")
    return value


def chain(records, names, layers):
    for name, before, after in zip(names, layers[:-1], layers[1:], strict=True):
        check(records[name]["before"] == sha(before) and records[name]["after"] == sha(after),
              "disk continuity")


def originals(arch, fixture):
    """Bind the serial-login fixture to the locked Alpine inputs."""
    files, links, configured = prepare_base.official_paths(arch)
    records = fixture["official_files"]
    locked = read(prepare_base.LOCK)[arch]
    archive = f"alpine-minirootfs-{rootfs.VERSION}-{arch}.tar.gz"
    check(fixture["native_sha256"] == prepare_base.HOST_SHA and fixture["sha256_packages"] == locked
          and fixture["apk_signatures"].count(": OK") == len(locked)
          and fixture["host_signature"] and fixture["runlevels"] == prepare_base.LEVELS
          and records.keys() == files | links.keys() | configured.keys(), "official file inventory")
    inputs = {archive} | {p for p in locked if p.endswith(".apk")}
    for path, record in records.items():
        check(record["source"] == "runlevel configuration" if path in configured else
              record["source"] in inputs, "unexpected file source")
        check(re.fullmatch(r"0[0-7]{3}", record["mode"]) and int(record["mode"], 8) & 0o111,
              "official file mode")
        if path in files:
            sha(record["sha256"])
    for path, target in (links | configured).items():
        check(records[path]["target"] == target and records[path]["target_sha256"] ==
              records[str(Path(path).parent/target)]["sha256"], "official symlink target")
    return len(records)


def system(folder, data, row, records):
    check(data["status"] == "pass" and row["gates"] == GATES, "system gates")
    accept.system.check_mounts(data, folder)
    a, b = data["A1"]["boot"], data["B1"]["boot"]
    for name, boot, program in (("A", a, "/bin/sh"), ("B", b, "/sbin/init")):
        serial = (folder/name/"serial.log").read_bytes()
        calls = Counter(m[2].decode() for m in TRACE.finditer(serial) if int(m[2]) < 1000)
        check(boot == read(folder/name/"syscalls.json") and boot["pid1"] == program
              and boot["interpreter"] == f"/lib/ld-musl-{data['arch']}.so.1"
              and boot["tls"] and boot["auxv"] and boot["exit_status"] == 0
              and not boot["enosys"] and calls == boot["syscalls"]
              and data["token"].encode() in serial, "PID 1, sentinel or syscall evidence")
    check(a["cow"] > 0 and all(a["syscalls"][str(n)] for n in accept.system.required_calls(data["arch"]))
          and data["A2"]["wait"] == [37,143] and data["A2"]["interrupted_read"] is True
          and data["A2"]["short_write"] > 0 and data["A3"]["file"]["links"] == 2, "Unix gates")
    levels = data["B1"]["runlevels"]
    login = data["B2"]
    accept.system.check_login_inputs(folder/"B", login, data["arch"])
    check(set(levels) == {"sysinit","boot","default","shutdown"}
          and all(level["status"] == 0 for level in levels.values()) and data["B1"]["failures"] == []
          and login["user"]["uid"] == 1000 and login["root"]["uid"] == 0
          and login["interrupt"] == 130 and login["service"]["stopped_status"] == 3
          and len({login["service"][key] for key in ("initial","started","restarted")}) == 3,
          "init, login or service")
    chain(records, ("A","B"), [data["layer"]["initial_sha256"], data["A3"]["after"], data["B1"]["after"]])
    log = (folder/"missing/serial.log").read_bytes()
    accept.system.check_missing_root(log)
    check(records["missing"]["before"] is records["missing"]["after"] is None
          and data["missing_root"] == "root device unavailable",
          "missing root was not rejected")
    return dict(gates=GATES, protected_logins=2, missing_root="rejected", persistent_layer=data["A3"]["after"])


def recovery(folder, data, records, kernel):
    start, cut, end = (data[k] for k in ("before","crash","recovered"))
    chain(records, ("A","B"), [data["fixture"]["initial_sha256"], data["interrupted_sha256"],
                               data["final_sha256"]])
    check(data["kernel_sha256"] == kernel and data["fsck"] == 0
          and not start["needs_recovery"] and cut["needs_recovery"] and not end["needs_recovery"]
          and start["sequence"] == cut["sequence"] == data["breakpoint"]["sequence"] != end["sequence"]
          and start["home_sha256"] == cut["home_sha256"] != end["home_sha256"]
          and cut["blocks"] == data["breakpoint"]["blocks"] > 0 and cut["start"] == 1
          and end["start"] == 0 and data["sentinel"].encode() in (folder/"B/serial.log").read_bytes(),
          "journal replay")
    return dict(interrupted_layer=data["interrupted_sha256"], replay="pass", fsck=0)


def n1(folder, data, row, records):
    check(data["status"] == "pass" and set(data["cases"]) == set(local.CASES)
          and row["packages"] == local.VERSIONS, "controlled network coverage")
    for case in local.CASES:
        trial = data["cases"][case]
        root = folder/case
        check(local.observe(data["arch"], case, root/"mirror") == trial["fixture"], "mirror evidence")
        layer = trial["layer"]["initial_sha256"]
        install = case == "install"
        names = ("first","restart") if install else ("first",)
        check(set(trial["boots"]) == set(names), "controlled boot set")
        for name in names:
            boot = trial["boots"][name]
            record = records[f"{case}/{name}"]
            check(boot["input_layer"] == record["before"] == layer
                  and boot["result"] == read(root/name/"result.json")
                  and boot["fsck"] == digest(root/name/"fsck.log")
                  and boot["wire"] == local.wire(root/name/"wire.pcap", case, name == "restart"),
                  "controlled boot evidence")
            layer = record["after"]
        state, publication = trial["state"], trial["publication"]
        check(publication["active"] == read(root/"active.json"), "selected volume")
        if install:
            check(trial["apk_status"] == 0 and state == trial["restart"]
                  and state["versions"] == local.VERSIONS and state["database"] != trial["before"]
                  and set(state["files"]) == set(local.FILES) and publication["decision"] == "published"
                  and publication["active"]["sha256"] == layer, "controlled installation")
        else:
            reason = "TLS: server hostname mismatch" if case == "wrong" else "BAD signature"
            check(state["database"] == trial["before"] and state["reason"] == reason
                  and publication["decision"] == "denied" and publication["candidate"] == layer
                  and publication["active"]["sha256"] == trial["layer"]["initial_sha256"],
                  "controlled negative case")
    return dict(packages=local.VERSIONS, rejected=["wrong","bad-index","bad-package"],
                database=sha(data["cases"]["install"]["state"]["database"]))


def n2(folder, data, row, records):
    package, run = data["package"], data["execution"]
    release = version(package["version"])
    external.audit_artifacts(folder, data)
    check(data["passed"] is True and data["suite"] == "N2" and data["clean_cache"] is True
          and data["absent_package"] == "openssl" and data["repositories"] == external.REPOS
          and row["package"] == "openssl-" + release and package["update_exit"] == package["add_exit"] == 0
          and data["tls"]["verified_hostname"] == external.HOST and data["tls"]["exit"] == 0
          and data["tls"]["chain"] and run == data["reboot_execution"] and run["exit"] == 0
          and run["hashes"][external.DB] != data["before"][external.DB], "public repository installation")
    wire = external.observe(folder/"install")
    external.correlate(folder/"install", wire)
    external.audit_metadata(folder/"install", data, wire)
    check(data["wire"] == wire and data["no_route"]["errno"] == 101 and data["timeout"]["errno"] == 110
          and {-101,-110} <= set(data["connect"]), "public network evidence")
    for key in ("installed","final"):
        check(data[key]["fsck_exit"] == 0 and data[key]["executable_matches_archive"] is True
              and f"\nV:{release}\n" in data[key]["installed"], "installed package identity")
    chain(records, ("install","reboot"), [data["layer"]["initial_sha256"], data["installed"]["disk"],
                                          data["final"]["disk"]])
    return dict(openssl=release, executable=sha(run["hashes"][external.BIN]),
                signed_package=sha(run["hashes"][package["archive"]]),
                signed_indexes=sorted(sha(h) for h in data["installed"]["indexes"].values()),
                no_route=101, timeout=110, retransmissions=len(wire["recovered"]["syn_us"])-1)


def failure(folder, case, data, row, records):
    publication = data["publication"]
    previous = data["previous"]
    check(set(records) == set(data["boots"]) == {"attempt","restart","last-good"}, "fault boot set")
    check(case == data["case"] and data["admission"] == publication["decision"] == "denied"
          and previous == publication["active"] == read(folder/"active.json")
          and previous["source"] == data["baseline"] and previous["sha256"] == data["initial"]
          and publication["candidate"] == data["after_restart"] and data["fsck"] == 0
          and data["original_db"] == data["active_db"] == data["before_db"]
          and data["initial_absence"] == data["active_absence"] == {
              "file_exit":dict.fromkeys(local.FILES, 1), "package_exit":dict.fromkeys(local.VERSIONS, 1)},
          "unsafe publication")
    chain(records, ("attempt","restart"), [data["initial"],data["before_restart"],data["after_restart"]])
    check(records["last-good"]["before"] == previous["sha256"], "rollback volume")
    for name, record in records.items():
        boot = data["boots"][name]
        check(record["before"] == boot["input_layer"] and read(folder/name/"result.json") == boot["result"]
              and digest(folder/name/"wire.pcap") == boot["wire"], "fault boot evidence")
    status = data.get("apk_status")
    check(set(data["installed"]) == set(local.VERSIONS) and set(data["files"]) == set(local.FILES)
          and all(type(value) is bool for key in ("installed", "files") for value in data[key].values()),
          "incomplete candidate state")
    unchanged = (data["before_db"] == data["after_db"] and not any(data["installed"].values())
                 and not any(data["files"].values()))
    check(row["published"] is False and row["apk_status"] == status
          and row["unchanged_candidate"] is data["unchanged"] is unchanged
          and (case == "dependency" or unchanged), "fault disposition")
    if case == "interruption":
        event = faults.interrupted_transfer(data["arch"], folder/"mirror", restarted=True)
        check(status is None and event == data["interruption"],
              "interrupted download")
    else:
        faults.audit_space_error(case, status, folder/"attempt")
    return dict(published=False, unchanged_candidate=unchanged, apk_status=status, active_db=sha(data["active_db"]))


def preset_count(arch, fingerprint):
    # Only the CPU line changed in the transition to the SMP presets.
    # Accept the old digest for replay without accepting an arbitrary
    # mismatched digest as proof of single-CPU configuration.
    current = (accept.ROOT / f"config/{arch}-alpine.toml").read_bytes()
    if sha(fingerprint) == hashlib.sha256(current).hexdigest():
        return 4
    legacy = current.replace(b"cpus = 4\n", b"cpus = 1\n", 1)
    check(legacy != current and fingerprint == hashlib.sha256(legacy).hexdigest(),
          "unknown Linux preset")
    return 1


def architecture(root, arch, product, tests, serials):
    folder = root/arch
    fixture, probe = read(folder/"fixture.json"), read(folder/"probe.json")
    cpu, _, archive = rootfs.TARGETS[arch]
    for meta in (fixture, probe):
        check(meta["arch"] == arch and meta["version"] == rootfs.VERSION and meta["machine"] == cpu
              and meta["sha256"][f"alpine-minirootfs-{rootfs.VERSION}-{arch}.tar.gz"] == archive
              and re.findall(r"^\[GNUPG:\] VALIDSIG (\S+)", meta["signature"], re.M) == [rootfs.KEY],
              "fixture identity")
    source = sha(fixture["initial_sha256"])
    inventory = originals(arch, fixture)
    binary, info = product["slices"][arch], product["products"][arch]
    kernel = sha(binary["kernel_sha256"])
    # Older authenticated reports used a single-CPU preset. The preset
    # digest in current evidence must describe the four-CPU configuration.
    preset_cpus = preset_count(arch, info["preset_sha256"])
    check(binary["machine"] == cpu and binary["loader"] == accept.media.PLATFORMS[arch][1]
          and info["elfs"]["system/kernel.elf"] == kernel and info["product"]["targets"] == [arch]
          and info["qemu"] == {"machine":accept.machine_for(arch),"cpus":preset_cpus,"memory-mib":2048}, "product identity")
    stages = {}
    histogram = Counter()
    for case, filename in TESTS.items():
        path = folder/case
        row = tests[case]
        check(row["status"] == "pass" and row["boots"] == BOOT_COUNT[case]
              and row["evidence"] == f"{arch}/{case}/{filename}"
              and row["sha256"] == digest(path/filename), "stage digest or coverage")
        data = read(path/filename)
        check(data["arch"] == arch and (
            data["image_sha256"] == product["image"] if case == "recovery" else
            all(data[key] == product[key] for key in ("image","manifest"))), "stage image")
        records, missing = accept.records_for(arch, path, case, product, histogram=histogram)
        check(not missing and records == read(path/"transcripts.json"), "serial transcript")
        for name, record in records.items():
            launch = read(path/name/"launch.json")
            end = {("recovery","A"):-9, ("interruption","attempt"):137}.get((case,name), 0)
            check(record["serial"] not in serials and record["end"] == end and record["seconds"] > 0
                  and launch["uefi"] == binary["loader"] and any(
                      Path(arg).name == "qemu-system-"+arch for arg in launch["command"]),
                  "duplicate boot or launch mismatch")
            if arch == "x86_64":
                argv = launch["command"]
                check(argv.count("-accel") == 1 and argv.index("-accel")+1 < len(argv) and
                      product["platform"] == accept.platform_for(product["slices"], argv[argv.index("-accel")+1]),
                      "inconsistent AMD64 accelerator")
            serials.add(record["serial"])
        if case in faults.CASES:
            layers = [read(path/"quarantine.ext4.json")]
            check(data["baseline"] == source and layers[0]["initial_sha256"] == data["initial"],
                  "fault baseline")
        elif case == "N1":
            check(data["source"] == source, "mirror baseline")
            layers = [trial["layer"] for trial in data["cases"].values()]
        else:
            layers = [data["fixture" if case == "recovery" else "layer"]]
        for layer in layers:
            check(layer["arch"] == arch and layer["source"] == source and layer["volume"] == fixture["volume"]
                  and layer["files"]["/usr/local/bin/probe"]["sha256"] == sha(probe["probe_sha256"])
                  and layer["files"]["/etc/glenda.trace"] == FULL_TRACE, "root, probe or tracing identity")
        if case in faults.CASES:
            details = failure(path, case, data, row, records)
        elif case == "recovery":
            details = recovery(path, data, records, kernel)
        else:
            details = {"system":system, "N1":n1, "N2":n2}[case](path, data, row, records)
        distinct = set().union(*(record["syscall_numbers"] for record in records.values()))
        stages[case] = dict(status="pass", boots=len(records), sha256=row["sha256"],
                            syscall_returns=sum(record["syscall_returns"] for record in records.values()),
                            syscall_numbers=sorted(distinct), **details)
    numbers = sorted({nr for nr, _ in histogram})
    counts = {str(nr): dict(returns=histogram[nr, False] + histogram[nr, True],
                            errno=histogram[nr, True]) for nr in numbers}
    check(histogram.total() == sum(t["syscall_returns"] for t in stages.values()),
          "inconsistent syscall totals")
    return dict(kernel=kernel, loader=sha(binary["loader_sha256"]), root=source, archive=archive,
                syscall_counts=counts,
                official_files=inventory,
                qemu=version(info["emulator"].split()[3]), probe=sha(probe["probe_sha256"]),
                packages={name:version(fixture["packages"][name]) for name in
                          ("busybox","musl","alpine-base","openrc","apk-tools")}, tests=stages)


def coverage(report):
    check(report.get("status") != "changed-source", "changed-source")
    check(report.get("same_revision") is True, "revision unconfirmed")
    check(report.get("status") == "pass" and report["live"] is True and report["physical"] == "not-run"
          and accept.complete_set(report["tests"])
          and report["boot_count"] == len(report["tests"]) * sum(BOOT_COUNT.values())
          and all(set(rows) == set(TESTS) and all(row["status"] == "pass" for row in rows.values())
                  for rows in report["tests"].values()), "full live multi-ISA pass required")


def audit(root, expected=None, *, authenticate=False):
    path = root/"acceptance.json"
    anchor = digest(path)
    check(expected is None or anchor == expected, "acceptance SHA-256 mismatch")
    report = read(path)
    coverage(report)
    revision = report["revision"]
    check(re.fullmatch("[0-9a-f]{40}", revision["commit"]) and type(revision["modified"]) is bool
          and re.fullmatch(r"\d{8}T\d{6}Z-[a-f0-9]{6}", report["started"])
          and re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?\+00:00", report["finished"]),
          "revision or run identity")
    check(accept.evidence_digest(root) == report["evidence_sha256"], "evidence tree SHA-256 mismatch")
    product = read(root/"product.json")
    arches = sorted(report["tests"])
    platform = report["platform"]
    check(platform in {accept.platform_for(arches, accel) for accel in ("tcg", "kvm")}, "unknown platform")
    check(digest(root/"product.json") == report["product_sha256"]
          and product["platform"] == report["platform"] == platform
          and product["image"] == sha(report["image"]) and product["manifest"] == sha(report["manifest"])
          and set(product["products"]) == set(product["slices"]) == set(arches), "product digest or platform")
    accept.verify_bindings(product["catalog"], product["resolved"])
    serials = set()
    results = {arch:architecture(root, arch, product, report["tests"][arch], serials) for arch in arches}
    check(len(serials) == len(list(root.rglob("serial.log"))) == report["boot_count"], "unexpected boot count")
    if authenticate:
        from wire.authenticate import verify
        for arch in arches:
            folder = root/arch/"N2"
            verify(folder, read(folder/"n2.json"), read(root/arch/"fixture.json")["official_files"])
    return dict(status="pass", boot_count=report["boot_count"], platform=platform, physical="not-run", alpine=rootfs.VERSION,
                live=report["live"], same_revision=report["same_revision"],
                offline_signature_recheck=authenticate,
                started=report["started"], finished=report["finished"], commit=revision["commit"],
                worktree_sha256=sha(revision["worktree_sha256"]), modified=revision["modified"],
                acceptance_sha256=anchor, evidence_sha256=report["evidence_sha256"],
                image=product["image"], manifest=product["manifest"], product_sha256=report["product_sha256"],
                binding_sha256=sha(product["catalog"]["bindings"]["catalog"]),
                resident_modules=24, service_bindings=27, results=results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--sha256", help="trusted acceptance.json SHA-256")
    parser.add_argument("--authenticate", action="store_true",
                        help="recheck N2 signatures and selection with cached signed Mini and pinned host apk")
    parser.add_argument("--output", type=Path, help="new file outside the report (default stdout)")
    args = parser.parse_args()
    try:
        root = args.directory.resolve()
        check(not args.output or not args.output.resolve().is_relative_to(root), "output inside report")
        summary = json.dumps(audit(root, args.sha256, authenticate=args.authenticate), indent=2, allow_nan=False)
        if args.output:
            with args.output.open("x") as stream:
                print(summary, file=stream)
        else:
            print(summary)
    except Invalid as error:
        parser.exit(1, f"audit failed: {error}\n")
    except Exception as error:
        # Raw I/O, JSON and capture errors can contain private paths and addresses.
        parser.exit(1, f"audit failed: missing or invalid evidence or output ({type(error).__name__})\n")


if __name__ == "__main__":
    main()
