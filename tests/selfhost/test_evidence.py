"""Integrity checks on private self-hosting transcripts and summary inputs."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tools/selfhost"))
import evidence as ev


class Evidence(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def write(self, name, data):
        p = self.root/name
        p.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(data, bytes):
            p.write_bytes(data)
        else:
            p.write_text(json.dumps(data))
        return ev.digest(p)

    def test_stopped_sources(self):
        # A disposable filesystem with a synthetic trusted Git object listing.
        src = self.root/"stage/opt/work/src"
        (src/"lib").mkdir(parents=True)
        (src/"target").mkdir()
        (src/".git").mkdir()
        (src/"target/output").write_bytes(b"ignored")
        (src/".git/index").write_bytes(b"ignored")
        program = src/"lib/main"
        program.write_bytes(b"good")
        program.chmod(0o755)
        link = src/"link"
        link.symlink_to("lib/main")
        image = self.root/"scratch"
        with image.open("wb") as stream:
            stream.truncate(16 << 20)
        listing = b"040000 tree " + b"a"*40 + b" -\tlib\0"
        for name, mode, data in ((b"lib/main", b"100755", b"good"), (b"link", b"120000", b"lib/main")):
            size = str(len(data)).encode()
            oid = ev.hashlib.sha1(b"blob "+size+b"\0"+data).hexdigest().encode()
            listing += mode+b" blob "+oid+b" "+size+b"\t"+name+b"\0"
        original = ev.sp.check_output

        def trusted(args, **kwargs):
            if args[0] == "git":
                self.assertEqual(args[1], "--no-replace-objects")
                return listing if args[2] == "ls-tree" else b"tree "+b"a"*40+b"\n"
            return original(args, **kwargs)

        def verify():
            ev.sp.run(["mkfs.ext4", "-q", "-F", "-d", self.root/"stage", image], check=True)
            with patch.object(ev.sp, "check_output", side_effect=trusted):
                return ev.source_tree(image, "b"*40)

        self.assertEqual(verify(), dict(source_tree="a"*40, source_files=2))
        for change, reason in (
            (lambda: program.chmod(0o644), "executable"),
            (lambda: program.write_bytes(b"evil"), "content"),
            (lambda: program.unlink(), "missing"),
            (lambda: (src/"extra").touch(), "unexpected"),
            (lambda: (link.unlink(), link.symlink_to("lib/evil")), "content"),
            (lambda: (link.unlink(), link.write_bytes(b"lib/main")), "type"),
            (lambda: (link.unlink(), link.symlink_to("/outside")), "content"),
        ):
            with self.subTest(reason=reason):
                change()
                with self.assertRaisesRegex(RuntimeError, reason):
                    verify()
                program.write_bytes(b"good")
                program.chmod(0o755)
                (src/"extra").unlink(missing_ok=True)
                link.unlink()
                link.symlink_to("lib/main")

    def test_head_origin_and_packed_refs(self):
        commit = "a"*40
        bare = ev.rebuild.SOURCE+"/.git/"
        layout = {bare+"config":f'[remote "origin"]\nurl={ev.rebuild.REMOTE}\n'.encode(),
                  bare+"HEAD":commit.encode()}
        with patch.object(ev, "disk_cat", lambda _, p: layout.get(p,b"")):
            ev.checkout(None, commit)
            layout[bare+"HEAD"] = b"ref: refs/heads/next\n"
            layout[bare+"packed-refs"] = (commit+" refs/heads/next\n").encode()
            ev.checkout(None, commit)
            layout[bare+"packed-refs"] *= 2
            with self.assertRaisesRegex(RuntimeError, "ambiguous"):
                ev.checkout(None, commit)
            layout[bare+"refs/heads/next"] = commit.encode()
            ev.checkout(None, commit)
            with self.assertRaisesRegex(RuntimeError, "HEAD"):
                ev.checkout(None, "b"*40)
            layout[bare+"config"] = b'[remote "origin"]\nurl=file:///imported-tree\n'
            with self.assertRaisesRegex(RuntimeError, "origin"):
                ev.checkout(None, commit)

    def test_only_executed_successful_command(self):
        cmd = "uname -m"
        inputs = [dict(offset=0, data=cmd + '; printf \'\\n%s=%s\\n\' G_abcdef1234 "$?"\n')]
        ok = b"aarch64\nG_abcdef1234=0\n"
        self.assertIn("aarch64", ev.invocation(inputs, ok, cmd))
        for raw in (ok+ok, ok.replace(b"=0",b"=1"), b"aarch64\n"):
            with self.assertRaises(RuntimeError):
                ev.invocation(inputs, raw, cmd)
        with self.assertRaises(RuntimeError):
            ev.invocation(inputs, ok, "uname -a")

    def test_shutdown_and_launch(self):
        launch = dict(arch="aarch64", uefi="BOOTAA64.EFI",
                      command=["qemu-system-aarch64","-drive","if=pflash,readonly=on"],
                      layer="a"*64)
        self.write("launch.json", launch)
        self.write("input.json", [])
        raw = b"GLENDA:FLUSH status=0\nGLENDA:ENVIRONMENT_REAPED\n"
        result = dict(returncode=0, layer="b"*64, serial=self.write("serial.log",raw))
        self.write("result.json",result)
        ev.boot(self.root,"aarch64")
        self.write("serial.log",raw+b"changed")
        with self.assertRaisesRegex(RuntimeError, "changed"):
            ev.boot(self.root,"aarch64")
        for bad in (b"GLENDA:FAIL bad", b"GLENDA:BLOCK_ERROR op=6 offset=0 bytes=0 status=-110",
                    b"GLENDA:STOP_FAILED", b"GLENDA:FLUSH status=-5", b"GLENDA:FLUSH status=00"):
            result["serial"]=self.write("serial.log",bad+b"\n"+raw)
            self.write("result.json",result)
            with self.assertRaisesRegex(RuntimeError, "shutdown"):
                ev.boot(self.root,"aarch64")
        launch["command"].extend(["-kernel","host.elf"])
        self.write("launch.json",launch)
        with self.assertRaisesRegex(RuntimeError, "launch"):
            ev.boot(self.root,"aarch64")

    def interrupted(self):
        previous = dict(arch="aarch64", commit="a"*40, workload="glenda", layer="b"*64)
        launch = dict(arch="aarch64", uefi="BOOTAA64.EFI", image="1"*64, manifest="2"*64,
                      layer=previous["layer"], command=[
                          "qemu-system-aarch64", "-drive", "if=pflash,readonly=on", "-m", "2048",
                          "-drive", "if=none,format=raw,id=root,file=/test.ext4",
                          "-netdev", "user,id=n,hostfwd=tcp:127.0.0.1:1234-:22"])
        self.write("builder/launch.json", launch)
        indexes = [f"/opt/apk/{repo}/aarch64/APKINDEX.tar.gz" for repo in ("main", "community")]
        raw = b"GLENDA:FLUSH status=0\n"
        inputs = []
        for cmd, output in (("apk verify "+" ".join(indexes), [p+": OK" for p in indexes]),
                            (ev.rebuild.APK, ["OK: installed"])):
            tag = f"G_{len(inputs):010x}"
            inputs.append(dict(offset=len(raw), data=cmd + r"; printf '\n%s=%s\n' " + tag + ' "$?"\n'))
            raw += ("\n".join(output+[tag+"=0"])+"\n").encode()
        self.write("builder/input.json", inputs)
        result = dict(returncode=-9, layer="c"*64, serial=self.write("builder/serial.log", raw))
        self.write("builder/result.json", result)
        report = dict(arch="aarch64", commit=previous["commit"], workload="glenda", resume=True,
                      remote=ev.rebuild.REMOTE, status="failed", build_exit=255,
                      git_log_sha256=self.write("git.log", b"a"*40+b"\n"),
                      build_log_sha256=self.write("build.log", b"building\n"),
                      memory_mib=2048, build_seconds=12)
        self.write("report.json", report)
        self.write("stopped.sha256", b"c"*64+b"  /test.ext4\n")
        check = (b"e2fsck 1.47.0 (5-Feb-2023)\nPass 1: Checking inodes, blocks, and sizes\n"
                 b"Pass 2: Checking directory structure\nPass 3: Checking directory connectivity\n"
                 b"Pass 4: Checking reference counts\nPass 5: Checking group summary information\n"
                 b"test: 1/2 files (0.0% non-contiguous), 3/4 blocks\n")
        self.write("before.fsck", check)
        self.write("stopped.fsck", check)
        return previous, launch, result, report, raw

    def test_interrupted_history(self):
        prev, launch, result, report, raw = self.interrupted()
        row = ev.history(self.root, prev, False)
        self.assertIs(row["interrupted"], True)
        self.assertEqual(row["returncode"], -9)
        self.assertEqual(row["stopped_fsck"], ev.digest(self.root/"stopped.fsck"))
        self.assertEqual(row["layer"], result["layer"])
        with self.assertRaisesRegex(RuntimeError, "replaced"):
            ev.history(self.root, prev | dict(layer="9"*64), False)
        with self.assertRaisesRegex(RuntimeError, "replaced"):
            ev.history(self.root, row, False)
        with self.assertRaises(RuntimeError):
            ev.boot(self.root/"builder", "aarch64")
        self.write("report.json", report | dict(status="pass", build_exit=0))
        with self.assertRaisesRegex(RuntimeError, "guest exit"):
            ev.history(self.root, prev, True)
        self.write("report.json", report | dict(build_exit=4))
        with self.assertRaisesRegex(RuntimeError, "guest exit"):
            ev.history(self.root, prev, False)
        self.write("builder/result.json", result | dict(returncode=0, serial=self.write(
            "builder/serial.log", raw+b"GLENDA:ENVIRONMENT_REAPED\n")))
        clean = ev.history(self.root, prev, False)
        self.assertFalse({"interrupted", "returncode", "stopped_fsck"} & clean.keys())

    def test_interrupted_rejections(self):
        prev, _, result, report, raw = self.interrupted()
        for name, value in (("stopped.fsck", None), ("stopped.sha256", None),
                            ("stopped.sha256", b"d"*64+b"  /test.ext4\n"),
                            ("stopped.sha256", b"c"*64+b"  /wrong.ext4\n"),
                            ("stopped.sha256", (b"c"*64+b"  /test.ext4\n")*2),
                            ("stopped.fsck", (self.root/"stopped.fsck").read_bytes()+b"error\n"),
                            ("git.log", b"bad"), ("build.log", b""), ("builder/input.json", []),
                            ("builder/serial.log", raw+b"changed"),
                            ("builder/result.json", result | dict(returncode=-15)),
                            ("builder/result.json", result | dict(returncode=-9.0)),
                            ("report.json", report | dict(status="pass"))):
            with self.subTest(name=name):
                self.interrupted()
                if value is None:
                    (self.root/name).unlink()
                else:
                    self.write(name, value)
                with self.assertRaises(RuntimeError):
                    ev.history(self.root, prev, False)
        self.interrupted()
        for bad in (raw+b"GLENDA:FAIL", raw+b"GLENDA:ENVIRONMENT_REAPED", raw+b"GLENDA:BLOCK_ERROR",
                    raw+b"GLENDA:FLUSH status=1", raw.replace(b"OK:", b"ERROR:")):
            self.write("builder/result.json", result | dict(serial=self.write("builder/serial.log", bad)))
            with self.assertRaises(RuntimeError):
                ev.history(self.root, prev, False)

    def test_checkout_rejects_failed_status_without_output(self):
        (self.root/"src/.git").mkdir(parents=True)
        commit = "a"*40
        stub = ('git(){ case "$1" in remote) echo '+ev.rebuild.REMOTE+';; '
                'rev-parse) echo '+commit+';; status) return 128;; fsck) return 0;; esac; }; '
                'sync(){ :; }; ')
        with patch.object(ev.rebuild, "WORK", str(self.root)):
            cmd = stub + ev.rebuild.checkout(commit, True)
        result = ev.sp.run(["sh", "-c", cmd], capture_output=True)
        self.assertEqual(result.returncode, 128)

    def test_rejects_failed_or_unlinked_attempts(self):
        record = dict(arch="aarch64", commit="a"*40, remote=ev.rebuild.REMOTE, workload="linux",
                      status="failed", build_exit=2, resume=False)
        self.write("report.json",record)
        with self.assertRaisesRegex(RuntimeError,"did not succeed"):
            ev.history(self.root,None,True)
        self.write("report.json", record | dict(build_exit=False))
        with self.assertRaisesRegex(RuntimeError, "recorded build exit"):
            ev.history(self.root, None, False)
        record.update(status="pass",build_exit=0,resume=True)
        self.write("report.json",record)
        with self.assertRaisesRegex(RuntimeError,"earlier run"):
            ev.history(self.root,None,True)
        with self.assertRaisesRegex(RuntimeError,"identity"):
            ev.history(self.root,record | dict(arch="x86_64"),True)
        with self.assertRaisesRegex(RuntimeError, "resume inputs"):
            ev.history(self.root, record | dict(input_manifest_sha256="c"*64), True)
        with self.assertRaisesRegex(RuntimeError,"changed"):
            ev.audit(self.root,[],None,None,None,"0"*64)

    def test_requires_full_reboot_matrix(self):
        for arches in ((),("riscv64","aarch64"),("aarch64","riscv64","unknown")):
            with self.assertRaisesRegex(RuntimeError, "all three"):
                ev.glenda_output(self.root,dict(reboot=dict.fromkeys(arches)),None,None)
        with self.assertRaisesRegex(RuntimeError, "private guest binaries"):
            ev.glenda_output(self.root, dict(reboot=dict.fromkeys(ev.ARCHES)), None, None)

    def test_four_reboots_are_explicit(self):
        four = dict(reboot=dict.fromkeys(ev.alpine.SUPPORTED))
        with self.assertRaisesRegex(RuntimeError, "all three"):
            ev.glenda_output(self.root, four, None, None)
        with self.assertRaisesRegex(RuntimeError, "all four"):
            ev.glenda_output(self.root, dict(reboot=dict.fromkeys(ev.ARCHES)), None, None, True)
        with self.assertRaisesRegex(RuntimeError, "private guest binaries"):
            ev.glenda_output(self.root, four, None, None, True)

    def test_four_target_guest_product(self):
        targets = sorted(ev.alpine.SUPPORTED)
        rec = dict(reboot=dict.fromkeys(targets), image="a"*64, bootstrap="b"*64, commit="c"*40)
        index = dict(sha256="d"*64, modules=list(range(24)))
        product = dict(image=rec["image"], catalog=index, manifest="e"*64, resolved=list(range(27)),
                       slices=dict.fromkeys(targets), products={a:dict(elfs=list(range(25))) for a in targets})
        for arch in targets:
            (self.root/f"media/bin/glenda-{arch}-alpine/release/{arch}").mkdir(parents=True)
        self.write("product.json", product)
        self.write("manifest.json", {})
        self.write("files.jsonl", {})
        marker = f"4 ISA(s), kernel FatELF SHA-256 {index['sha256']}\n"
        end = f"{rec['image']}  target/{ev.rebuild.UNIVERSAL}/glenda.img\n"
        self.write("build.log", (marker+end).encode())
        def cat(disk, path):
            return rec["commit"].encode() if path.endswith("/commit") else (self.root/Path(path).name).read_bytes()
        with (patch.object(ev.alpine, "inspect", return_value=product),
              patch.object(ev.verify_inputs, "validate", return_value=("f"*64, 20)) as inputs,
              patch.object(ev, "disk_cat", side_effect=cat), patch.object(ev, "disk_digest", return_value=rec["image"]),
              patch.object(ev, "input_proof", return_value=dict(guest_verified_inputs=True)),
              patch.object(ev, "reboot", side_effect=lambda path, arch, *args: dict(boot=arch)) as reboot):
            result = ev.glenda_output(self.root, rec, self.root, self.root/"disk", True)
            self.assertEqual(sorted(result["reboots"]), targets)
            inputs.assert_called_once_with(self.root, rec["commit"], four_targets=True)
            self.assertEqual(reboot.call_count, 4)
            self.write("build.log", (marker.replace("4 ISA", "3 ISA")+end).encode())
            with self.assertRaisesRegex(RuntimeError, "checksums"):
                ev.glenda_output(self.root, rec, self.root, self.root/"disk", True)

    def test_apk_supplement_is_separate_and_versioned(self):
        log = (b"(1/2) Installing libmount (2.42.4-r3)\n"
               b"(2/2) Installing util-linux-dev (2.42.4-r3)\n"
               b"OK: 1476.9 MiB in 161 packages\n"
               b"/usr/lib/libuuid.so is owned by util-linux-dev-2.42.4-r3\n")
        sha = self.write("apk.log", log)
        path = self.root/"apk.log"
        self.assertEqual(ev.extra_packages(path),
                         dict(sha256=sha, installed={"libmount":"2.42.4-r3", "util-linux-dev":"2.42.4-r3"}))
        for bad in (log[:-4], log.replace(b"OK:", b"ERROR:"), log + log, log.split(b"\n", 1)[1]):
            self.write("apk.log", bad)
            with self.assertRaises(RuntimeError):
                ev.extra_packages(path)

    def test_input_proof_needs_current_marker_and_host_pin(self):
        rec = dict(commit="a"*40, input_manifest_sha256="b"*64, input_files=8)
        marker = b"Verified 8 dependency files, manifest SHA-256 " + b"b"*64 + b"\n"
        with patch.object(ev, "committed", return_value=b"current"), \
             patch.object(ev, "disk_cat", return_value=b"current"):
            proof = ev.input_proof(rec, marker, None, "b"*64, 8)
            self.assertTrue(proof["guest_verified_inputs"])
            self.assertFalse(proof["stopped_inputs_rechecked"])
            for r, log in ((rec, b""), (rec, marker*2), (dict(commit="a"*40), marker),
                           (rec | dict(input_files=7), marker)):
                with self.assertRaisesRegex(RuntimeError, "in-guest"):
                    ev.input_proof(r, log, None, "b"*64, 8)
            with patch.object(ev, "disk_cat", return_value=b"different"):
                with self.assertRaisesRegex(RuntimeError, "checkout script"):
                    ev.input_proof(rec, marker, None, "b"*64, 8)

    def test_missing_history_diagnostic(self):
        with patch.object(ev.sp, "check_output", side_effect=ev.sp.CalledProcessError(1, "git")):
            with self.assertRaisesRegex(RuntimeError, "git fetch"):
                ev.committed("a"*40, "tools/selfhost/guest-build.sh")

    def test_linux_couples_ssh_log_export_report_and_volume(self):
        product = dict(arch="arm64", sha256={})
        source = ev.linux
        for name in ev.linux_product.artifacts("arm64"):
            product["sha256"][name] = self.write("linux/"+name, name.encode())
        sums = ev.linux_product.checksums(product)
        self.write("linux/SHA256SUMS", sums)
        self.write("linux/.source-sha256", (source.SHA256+"\n").encode())
        log = (source.ARCHIVE+": OK\n").encode() + sums
        sha = self.write("build.log", log)
        report = dict(product, log=sha, source=source.ARCHIVE, source_sha256=source.SHA256)
        self.write("product.json", report)
        rec = dict(arch="aarch64", commit="a"*40)
        archive = "/opt/work/"+source.ARCHIVE
        marker = "/opt/work/linux-6.12/.source-sha256"
        script = ev.rebuild.SOURCE+"/tools/selfhost/linux-build.sh"
        data = {marker: (source.SHA256+"\n").encode(), script: b"script"}
        hashes = {"/opt/work/linux-out/arm64/"+name: ev.digest(self.root/"linux"/name)
                  for name in (*product["sha256"], "SHA256SUMS")}
        hashes[archive] = source.SHA256
        with patch.object(ev.linux_product, "verify", side_effect=lambda *_: product.copy()), \
                patch.object(ev, "committed", return_value=b"script"), \
                patch.object(ev, "disk_cat", side_effect=lambda _, p: data[p]), \
                patch.object(ev, "disk_digest", side_effect=lambda _, p: hashes[p]):
            self.assertEqual(ev.linux_output(self.root, rec, "disk"), dict(report, version="6.12"))
            for mapping in (data, hashes):
                for path in list(mapping):
                    with self.subTest(path=path), patch.dict(mapping, {path: b"replaced"}):
                        with self.assertRaisesRegex(RuntimeError, "stopped work volume"):
                            ev.linux_output(self.root, rec, "disk")
            self.write("product.json", product)
            with self.assertRaisesRegex(RuntimeError, "output record"):
                ev.linux_output(self.root, dict(arch="aarch64"))
            self.write("build.log", log[:-1])
            with self.assertRaisesRegex(RuntimeError, "checksums"):
                ev.linux_output(self.root, dict(arch="aarch64"))

    def test_fsck_rejects_partial_and_damaged_runs(self):
        log = b"".join(b"Pass %d: ok\n"%n for n in range(1,6)) + b"20 files (0.0%), 30 blocks\n"
        digest = self.write("fsck",log)
        self.assertEqual(ev.fsck(self.root/"fsck"),digest)
        for bad in (log[14:],log+b"WARNING",log+b"UNEXPECTED",
                    b"Warning: skipping journal recovery because doing a read-only filesystem check.\n"+log):
            self.write("fsck",bad)
            with self.assertRaisesRegex(RuntimeError, "volume check"):
                ev.fsck(self.root/"fsck")


if __name__ == "__main__":
    unittest.main()
