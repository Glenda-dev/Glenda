"""Read-only Alpine verifier tests. No guest, network or build artifacts needed."""
from collections import Counter
import json
import hashlib
import io
from pathlib import Path
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import audit
import accept
import console
from wire import accept as external


class EvidenceTests(unittest.TestCase):
    def test_linux_cpu_presets(self):
        for arch in ("aarch64", "riscv64", "x86_64", "loongarch64"):
            current = (accept.ROOT / f"config/{arch}-alpine.toml").read_bytes()
            legacy = current.replace(b"cpus = 4\n", b"cpus = 1\n")
            self.assertNotEqual(legacy, current)
            self.assertEqual(audit.preset_count(arch, hashlib.sha256(current).hexdigest()), 4)
            self.assertEqual(audit.preset_count(arch, hashlib.sha256(legacy).hexdigest()), 1)
            with self.assertRaises(audit.Invalid):
                audit.preset_count(arch, "0" * 64)

    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)/"report"
        self.root.mkdir()
        self.report = dict(status="pass", live=True, same_revision=True, physical="not-run",
                           boot_count=42, tests={arch:{case:dict(status="pass") for case in accept.TESTS}
                                                 for arch in accept.ARCHES})

    def test_three_isa_coverage(self):
        self.report["tests"]["x86_64"] = {case:dict(status="pass") for case in accept.TESTS}
        with self.assertRaises(audit.Invalid):
            audit.coverage(self.report)
        self.report["boot_count"] = 63
        audit.coverage(self.report)
        self.report["tests"]["x86_64"]["N2"]["status"] = "blocked"
        with self.assertRaises(audit.Invalid):
            audit.coverage(self.report)
        self.report["tests"]["other"] = self.report["tests"].pop("aarch64")
        with self.assertRaises(audit.Invalid):
            audit.coverage(self.report)

    def test_loongarch_is_additive(self):
        tests = self.report["tests"]
        for index, arch in enumerate(("loongarch64", "x86_64"), start=3):
            tests[arch] = {case:dict(status="pass") for case in accept.TESTS}
            with self.assertRaises(audit.Invalid):
                audit.coverage(self.report)
            self.report["boot_count"] = index * sum(accept.BOOT_COUNT.values())
            audit.coverage(self.report)
        tests["loongarch64"]["N2"]["status"] = "blocked"
        with self.assertRaises(audit.Invalid):
            audit.coverage(self.report)
        self.assertNotIn("loongarch64", accept.THREE)
        self.assertFalse(accept.complete_set(("loongarch64", "riscv64", "x86_64")))

    def test_coverage(self):
        audit.coverage(self.report)
        for changes in (dict(status="changed-source"), dict(same_revision=False), dict(status="incomplete"),
                        dict(live=False), dict(boot_count=41), dict(tests={"riscv64":{}})):
            with self.subTest(changes=changes), self.assertRaises(audit.Invalid):
                audit.coverage(self.report | changes)
        for tests in self.report["tests"].values():
            for case in accept.TESTS:
                row = tests.pop(case)
                with self.assertRaises(audit.Invalid):
                    audit.coverage(self.report)
                tests[case] = dict(status="pending")
                with self.assertRaises(audit.Invalid):
                    audit.coverage(self.report)
                tests[case] = row

    def test_tree_binds_contents_and_paths_but_not_disposable_layers(self):
        log = self.root/"serial.log"
        log.write_bytes(b"original")
        expected = accept.evidence_digest(self.root)
        (self.root/"trial.ext4").touch()
        (self.root/"acceptance.json").touch()
        self.assertEqual(accept.evidence_digest(self.root), expected)
        log.write_bytes(b"altered")
        self.assertNotEqual(accept.evidence_digest(self.root), expected)
        log.write_bytes(b"original")
        log.rename(self.root/"other.log")
        self.assertNotEqual(accept.evidence_digest(self.root), expected)
        log.symlink_to("other.log")
        with self.assertRaises(RuntimeError):
            accept.evidence_digest(self.root)
        log.unlink()
        (self.root/"server.key").touch()
        with self.assertRaises(RuntimeError):
            accept.evidence_digest(self.root)

    def test_rejected_root_reclaims_its_own_epoch(self):
        events = (b"GLENDA:PARTITION epoch=3 roles=0x1fffffe\r\n"
                  b"GLENDA:DEVICE role=6 virtio=0 version=2\r\n"
                  b"GLENDA:MANAGEMENT op=2 status=-19\r\n"
                  b"GLENDA:BOOT_ABORTED epoch=3 bytes=132120576\r\n"
                  b"GLENDA:FAIL root device unavailable\r\n")
        accept.system.check_missing_root(events)
        for bad in (events.replace(b"ABORTED epoch=3", b"ABORTED epoch=2"),
                    events.replace(b"132120576", b"0"), events.replace(b"BOOT_ABORTED", b"IGNORED"),
                    events + b"GLENDA:STOP_FAILED\n", events + b"GLENDA:ENVIRONMENT_REAPED\n"):
            with self.assertRaises(RuntimeError):
                accept.system.check_missing_root(bad)

    def test_reboot_continuity(self):
        a, b, c = [char*64 for char in "abc"]
        records = {"A":dict(before=a, after=b), "B":dict(before=b, after=c)}
        audit.chain(records, "AB", [a,b,c])
        records["B"]["before"] = a
        with self.assertRaises(audit.Invalid):
            audit.chain(records, "AB", [a,b,c])

    def test_password_read_requires_current_login_and_noecho(self):
        prompt = b"GLENDA:IMAGE slot=2 pid=399 kind=0 path=/bin/login detail=\nPassword: "
        mode = b"GLENDA:TRACE t=2 a=1014 b=0x0 c=0x18f d=0x0\n"
        applied = b"GLENDA:TRACE t=2 a=29 b=0x0 c=0x5402 d=0x0\n"
        waiting = b"GLENDA:TRACE t=2 a=1013 b=0x3f c=0x18f d=0x0\n"
        ready = prompt + mode + applied
        for prefix in (prompt, prompt+mode, ready, ready+waiting[:-1],
                       ready+waiting.replace(b"t=2", b"t=3"),
                       ready+waiting.replace(b"0x18f", b"0x199")):
            self.assertIsNone(console.login_reader(prefix))
        self.assertEqual(console.login_reader(ready+waiting), 399)
        for invalid in (applied, mode, applied+mode, mode.replace(b"t=2", b"t=3")+applied,
                        mode.replace(b"d=0x0", b"d=0x8")+applied,
                        mode.replace(b"c=0x18f", b"c=0x190")+applied,
                        mode+applied.replace(b"d=0x0", b"d=0x1")):
            with self.subTest(invalid=invalid), self.assertRaises(RuntimeError):
                console.login_reader(prompt+invalid+waiting)

    def test_login_replay_requires_distinct_ordered_sessions(self):
        def replay(sid=407, second=407, slot=2, wait=True, overlap=False):
            buf = bytearray()
            inputs = []
            for name, pid in (("glenda", 399), ("root", second)):
                buf.extend(f"GLENDA:IMAGE slot={slot} pid={pid} kind=0 path=/sbin/getty detail=\n".encode())
                inputs.append(dict(data=name+"\n", offset=len(buf)))
                buf.extend(f"GLENDA:IMAGE slot=2 pid={pid} kind=0 path=/bin/login detail=\nPassword: ".encode())
                buf.extend(f"GLENDA:TRACE t=2 a=1014 b=0x0 c={pid:#x} d=0x0\n".encode())
                buf.extend(b"GLENDA:TRACE t=2 a=29 b=0x0 c=0x5402 d=0x0\n")
                if name == "glenda" or wait:
                    buf.extend(f"GLENDA:TRACE t=2 a=1013 b=0x3f c={pid:#x} d=0x0\n".encode())
                inputs.append(dict(data="[login credential]", offset=len(buf)))
            if overlap:
                inputs[2]["offset"] = inputs[1]["offset"] - 1
            accept.write(self.root/"input.json", inputs)
            (self.root/"serial.log").write_bytes(buf)
            accept.system.check_login_inputs(self.root, dict(user=dict(sid=399), root=dict(sid=sid)))

        replay()
        for change in (dict(sid=None, wait=False), dict(sid=399, second=399), dict(overlap=True),
                       dict(sid=407.0), dict(sid=1, second=1), dict(slot=3)):
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                replay(**change)

    def test_serial_is_held_until_echo_check(self):
        for echoed in (False, True):
            folder = self.root/str(echoed)
            folder.mkdir()
            guest = console.Guest("aarch64", folder, None)
            log = folder/"serial.log"
            guest.log = log.open("xb", buffering=0)
            guest.proc = SimpleNamespace(stdin=io.BytesIO(), stdout=log.open("rb"),
                                         poll=lambda: 0, returncode=0)
            self.addCleanup(guest.log.close)
            self.addCleanup(guest.proc.stdout.close)
            prefix = b"Password: "
            guest.log.write(prefix)
            guest.serial.extend(prefix)
            guest.send("example-input", secret=True)
            suffix = (b"example-GLENDA:TRACE t=2 a=63 b=0x0 c=0x1 d=0x1\ninput" if echoed
                      else b"session started")
            with patch.object(console.select, "select", return_value=([1], [], [])), \
                    patch.object(console.os, "read", return_value=suffix):
                self.assertTrue(guest.receive(0))
            self.assertEqual(log.read_bytes(), prefix)
            with patch.object(console.select, "select", return_value=([], [], [])):
                if echoed:
                    with self.assertRaisesRegex(RuntimeError, "transcript discarded"):
                        guest.__exit__(None, None, None)
                    self.assertFalse(log.exists())
                    self.assertFalse((folder/"console.log").exists())
                else:
                    guest.__exit__(None, None, None)
                    self.assertEqual(log.read_bytes(), prefix+suffix)
                    self.assertEqual(accept.read(folder/"input.json")[0]["data"], "[login credential]")

    def record_command(self, directory, command, program, body, code=0):
        line = command + r"; printf '\n%s=%s\n' G_123456abcd " + '"$?"\n'
        previous = b"dd: No space left on device\n"
        # Exercise both a duplicate echo and line wrapping before exec.
        echo = line + "/ # " + line.replace("printf", "prin\ntf")
        event = f"GLENDA:IMAGE slot=2 pid=4 kind=0 path={program} detail=\n"
        text = echo + event + body + f"\nG_123456abcd={code}\n"
        (directory/"serial.log").write_bytes(previous + text.encode())
        accept.write(directory/"input.json", [dict(offset=len(previous), data=line)])

    def test_mount_snapshots_follow_the_console(self):
        rows = ["vda / ext4 rw 0 0", *(f"{kind} {path} {kind} rw 0 0"
                                        for path, kind in accept.system.PRESET.items())]
        result = {"A1": {}, "B1": {}}
        base = None
        for stage in ("A", "B"):
            directory = self.root/stage
            directory.mkdir()
            text = "\n".join(rows)
            if stage == "B":
                text = text.replace("/proc proc rw", "/proc proc ro")
            self.record_command(directory, "cat /proc/mounts", "/bin/cat", text)
            result[stage+"1"] = accept.system.mount_snapshot(directory, base)
            base = result[stage+"1"]["mount_evidence"]
        accept.system.check_mounts(result, self.root)
        self.assertTrue(base["views"]["/proc"]["options_differ_from_A"])
        base["views"]["/proc"]["initial_source"] = "init"
        with self.assertRaisesRegex(RuntimeError, "differs from serial"):
            accept.system.check_mounts(result, self.root)
        self.record_command(directory, "cat /proc/mounts", "/bin/cat", text.replace("/proc ", "/other "))
        with self.assertRaisesRegex(RuntimeError, "mount view mismatch"):
            accept.system.mount_snapshot(directory)

    def test_apk_space_error_must_belong_to_install(self):
        output = "ERROR: libmagic-5.48 failed to extract file: No space left on device"
        self.record_command(self.root, "apk add file", "/sbin/apk", output, 2)
        accept.faults.audit_space_error("dependency", 2, self.root)
        for body, code, path in (("other error", 2, "/sbin/apk"), (output, 0, "/sbin/apk"),
                                 (output, 2, "/bin/cat")):
            self.record_command(self.root, "apk add file", path, body, code)
            with self.assertRaises(RuntimeError):
                accept.faults.audit_space_error("dependency", 2, self.root)

    def resident(self):
        modules = [dict(name=f"svc{i}") for i in range(1,25)]
        edges = [[1,i,2] for i in range(2,25)] + [[2,i,2] for i in range(3,7)]
        resolved = {f"svc{a}/svc{b}":dict(provider=f"svc{b}/resident",
                    interface=f"glenda.resident.Svc{b}@1.0.0", methods=[1], digest="0"*64)
                    for a,b,_ in edges}
        descriptor = hashlib.sha256(json.dumps(resolved,indent=2).encode()).hexdigest()
        catalog = dict(modules=modules, bindings=dict(catalog=descriptor, routes=edges))
        data = f"GLENDA:APPROVED\nGLENDA:BINDINGS edges=27 catalog={descriptor}\n"
        data += "".join(f"GLENDA:RESIDENT svc{i} h={i} entry=0xff\n" for i in range(1,25))
        return dict(catalog=catalog, resolved=resolved), data.encode()

    def test_resident_binding_tamper(self):
        product, data = self.resident()
        accept.verify_bindings(product["catalog"], product["resolved"])
        accept.verify_services(data, product)
        with self.assertRaises(RuntimeError):
            accept.verify_services(data.replace(b"h=24 ", b"h=2 "), product)
        product["catalog"]["bindings"]["routes"][0][2] ^= 4
        with self.assertRaises(RuntimeError):
            accept.verify_services(data, product)
        product["resolved"]["svc1/svc2"]["methods"] = [1,2]
        with self.assertRaises(RuntimeError):
            accept.verify_bindings(product["catalog"], product["resolved"])

    def test_network_diagnosis_never_grants_a_pass(self):
        folder = self.root/"install"
        folder.mkdir()
        commands = folder/"commands.jsonl"
        def record(text="temporary error", code=1, request="apk update"):
            commands.write_text(json.dumps(dict(command=request, exit=code, output=text)) + "\n")

        with patch.object(accept.sp, "run") as curl:
            curl.return_value.returncode = 6
            record()
            self.assertEqual(accept.external_blocker(self.root)["curl_exit"], 6)
            for status in (0, 22, 60):
                curl.return_value.returncode = status
                self.assertIsNone(accept.external_blocker(self.root))
            curl.reset_mock()
            for change in (dict(text="BAD signature"), dict(text="temporary error: certificate"),
                           dict(code=0), dict(request="test ! -e /usr/bin/openssl")):
                record(**change)
                self.assertIsNone(accept.external_blocker(self.root))
            curl.assert_not_called()

    def test_verified_paths_require_two_distinct_index_results(self):
        apk = "/root/openssl-3.5.10-r0.apk"
        indexes = [external.CACHE + f"APKINDEX.{i:08x}.tar.gz" for i in range(2)]
        package = dict(version="3.5.10-r0", archive=apk, verify=apk + ": OK",
                       signed_indexes="\n".join(p + ": OK" for p in indexes))
        self.assertEqual(external.verified_paths(package), [apk, *indexes])
        for change in (dict(archive=apk + ".other"), dict(verify=apk + ": BAD"),
                       dict(signed_indexes=(indexes[0] + ": OK\n") * 2),
                       dict(signed_indexes=package["signed_indexes"].replace("00000001", "../bad")),
                       dict(version="../3.5.10-r0")):
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                external.verified_paths(package | change)

    def test_retained_artifact_consistency(self):
        # These synthetic members exercise offline structure and byte checks.
        # Only the live test calls Alpine's apk to authenticate real signatures.
        def archive(items):
            buffer = io.BytesIO()
            with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
                for name, content in items:
                    info = tarfile.TarInfo(name)
                    info.mode = 0o755 if name == "usr/bin/openssl" else 0o644
                    info.size = len(content)
                    tar.addfile(info, io.BytesIO(content))
            return buffer.getvalue()

        signature = (".SIGN.RSA.alpine-test.rsa.pub", b"format-only")
        package_info = b"pkgname = openssl\npkgver = 3.5.10-r0\narch = aarch64\n"
        apk = "/root/openssl-3.5.10-r0.apk"
        indexes = [external.CACHE + f"APKINDEX.{i:08x}.tar.gz" for i in range(2)]
        package = dict(version="3.5.10-r0", archive=apk, verify=apk + ": OK",
                       signed_indexes="\n".join(p + ": OK" for p in indexes))
        files = {apk: archive([signature, (".PKGINFO", package_info), ("usr/bin/openssl", b"program")]),
                 indexes[0]: archive([signature, ("APKINDEX", b"\nP:openssl\nV:3.5.10-r0\nA:aarch64\n")]),
                 indexes[1]: archive([signature, ("APKINDEX", b"\nP:other\n")])}
        folder = self.root/"artifacts"
        folder.mkdir()
        for path, raw in files.items():
            (folder/Path(path).name).write_bytes(raw)
        run = dict(hashes={path: hashlib.sha256(raw).hexdigest()
                           for path, raw in (files | {external.BIN: b"program"}).items()})
        state = dict(indexes={Path(path).name: run["hashes"][path] for path in indexes})
        artifacts = external.retained(package, run)
        evidence = dict(arch="aarch64", package=package, execution=run, reboot_execution=run,
                        installed=state, final=state, artifacts=artifacts)
        self.assertEqual(external.audit_artifacts(self.root, evidence), artifacts)
        for change in (dict(arch="riscv64"), dict(final=dict(indexes={})), dict(artifacts={}),
                       dict(reboot_execution={})):
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                external.audit_artifacts(self.root, evidence | change)
        with self.assertRaisesRegex(RuntimeError, "differs"):
            external.verify_payload(files[apk], "aarch64", package, dict(hashes={external.BIN: "0"*64}))
        index = folder/Path(indexes[0]).name
        index.write_bytes(files[indexes[1]])
        with self.assertRaisesRegex(RuntimeError, "digest"):
            external.audit_artifacts(self.root, evidence)
        index.unlink()
        index.symlink_to(Path(indexes[1]).name)
        with self.assertRaisesRegex(RuntimeError, "regular artifact"):
            external.audit_artifacts(self.root, evidence)

    def test_logs_must_match_results_and_media(self):
        product, serial = self.resident()
        image = dict(image="a"*64, manifest="b"*64, **product)
        image["products"] = {"aarch64": {"qemu": {"cpus":4, "memory-mib":2048}}}
        command = ["qemu-system-aarch64", "-smp", "4", "-m", "2048"]
        for name in ("install","reboot"):
            directory = self.root/name
            directory.mkdir()
            log = directory/"serial.log"
            log.write_bytes(serial + b"root=0x1 cpus=4\nonline=4 boot_hwid=0\n"
                            b"GLENDA:DISPATCH_SET cpus=4 first=0 offline=256\n"
                            b"GLENDA:CPU_RETIRED count=4\nGLENDA:ROOT_AUTHORIZED epoch=1\n"
                            b"GLENDA:TRACE t=1 a=1000 b=0x3f c=0x1 d=0x2\n"
                            b"GLENDA:TRACE t=1 a=63 b=0x0 c=0x1 d=0x1\n"
                            b"GLENDA:TRACE t=1 a=64 b=0x1 c=0x1 d=0x1\n"
                            b"GLENDA:ENVIRONMENT_REAPED\n"
                            b"GLENDA:MEMORY_RETURNED bytes=132120576\n")
            accept.write(directory/"launch.json", dict(arch="aarch64", layer="c"*64, command=command, **image))
            accept.write(directory/"result.json", dict(serial=audit.digest(log), seconds=1,
                                                       layer="d"*64, returncode=0))
        records, missing = accept.records_for("aarch64", self.root, "N2", image)
        for bad in (command + ["-smp","4"], command[:-1] + ["1024"],
                    command[:2] + ["1"] + command[3:]):
            with self.assertRaises(RuntimeError):
                accept.verify_resources(dict(command=bad), image["products"]["aarch64"]["qemu"],
                                        log.read_bytes(), True)
        for old in (b"cpus=4", b"online=4", b"count=4"):
            with self.assertRaises(RuntimeError):
                accept.verify_resources(dict(command=command), image["products"]["aarch64"]["qemu"],
                                        log.read_bytes().replace(old, old[:-1]+b"1"), True)
        self.assertFalse(missing)
        self.assertEqual(records["install"]["syscall_returns"], 2)
        self.assertEqual(records["reboot"]["syscall_numbers"], [63, 64])
        self.assertFalse((self.root/"transcripts.json").exists())
        with self.assertRaises(RuntimeError):
            accept.records_for("aarch64", self.root, "N2", image | dict(image="e"*64))
        record = directory/"result.json"
        data = json.loads(record.read_bytes())
        raw = log.read_bytes()
        for value, negative, absent in ((0, False, False), (2**64-4096, False, False),
                                        (2**64-4095, True, False), (2**64-38, True, True),
                                        (2**64-1, True, False)):
            log.write_bytes(raw.replace(b"a=64 b=0x1 c=0x1 d=0x1", f"a=64 b=0x1 c=0x1 d={value:#x}".encode()))
            accept.write(record, data | dict(serial=audit.digest(log)))
            counts = Counter()
            _, missing = accept.records_for("aarch64", self.root, "N2", image, histogram=counts)
            self.assertEqual(counts, Counter([(63, False), (63, False), (64, False), (64, negative)]))
            self.assertEqual(missing, Counter([64] if absent else []))
        log.write_bytes(raw.replace(b"d=0x1", b"d=0x10000000000000000"))
        accept.write(record, data | dict(serial=audit.digest(log)))
        with self.assertRaisesRegex(RuntimeError, "return width"):
            accept.records_for("aarch64", self.root, "N2", image)
        for changed in (raw.replace(b"GLENDA:TRACE", b"missing"),
                        raw.replace(b"b=0x3f", b"b=0x40"),
                        raw.replace(b"a=64", b"a=0")):
            log.write_bytes(changed)
            accept.write(record, data | dict(serial=audit.digest(log)))
            with self.assertRaisesRegex(RuntimeError, "syscall return trace"):
                accept.records_for("aarch64", self.root, "N2", image)
        log.write_bytes(b"altered")
        with self.assertRaises(RuntimeError):
            accept.records_for("aarch64", self.root, "N2", image)
        log.unlink()
        with self.assertRaises(RuntimeError):
            accept.records_for("aarch64", self.root, "N2", image)

    def test_cli_fail_closed(self):
        path = self.root/"acceptance.json"
        path.write_text(json.dumps(dict(status="changed-source", error="private detail")))
        with self.assertRaisesRegex(audit.Invalid, "SHA-256"):
            audit.audit(self.root, "0"*64)
        for output in (self.root/"summary.json", self.root.parent/"summary.json"):
            result = subprocess.run([sys.executable, audit.__file__, self.root, "--output", output],
                                    capture_output=True)
            self.assertEqual(result.returncode, 1)
            self.assertFalse(output.exists())
            self.assertFalse(result.stdout)
            self.assertNotIn(b"private detail", result.stderr)

    def test_public_fields(self):
        for value in ("1.2.3.4", "3.5.10-r0 password", "token", "3.5.10-r0\n"):
            with self.assertRaises(audit.Invalid):
                audit.version(value)
        with self.assertRaises(audit.Invalid):
            audit.sha("private " + "a"*64)


if __name__ == "__main__":
    unittest.main()
