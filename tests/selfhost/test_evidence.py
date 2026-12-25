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
        result["serial"]=self.write("serial.log",b"GLENDA:FAIL bad\n"+raw)
        self.write("result.json",result)
        with self.assertRaisesRegex(RuntimeError, "shutdown"):
            ev.boot(self.root,"aarch64")
        launch["command"].extend(["-kernel","host.elf"])
        self.write("launch.json",launch)
        with self.assertRaisesRegex(RuntimeError, "launch"):
            ev.boot(self.root,"aarch64")

    def test_rejects_failed_or_unlinked_attempts(self):
        record = dict(arch="aarch64", commit="a"*40, remote=ev.rebuild.REMOTE, workload="linux",
                      status="failed", build_exit=2, resume=False)
        self.write("report.json",record)
        with self.assertRaisesRegex(RuntimeError,"did not succeed"):
            ev.history(self.root,None,True)
        record.update(status="pass",build_exit=0,resume=True)
        self.write("report.json",record)
        with self.assertRaisesRegex(RuntimeError,"earlier run"):
            ev.history(self.root,None,True)
        with self.assertRaisesRegex(RuntimeError,"identity"):
            ev.history(self.root,record | dict(arch="x86_64"),True)
        with self.assertRaisesRegex(RuntimeError,"changed"):
            ev.audit(self.root,[],None,None,None,"0"*64)

    def test_requires_full_reboot_matrix(self):
        for arches in ((),("riscv64","aarch64"),("aarch64","riscv64","unknown")):
            with self.assertRaisesRegex(RuntimeError, "all three"):
                ev.glenda_output(self.root,dict(reboot=dict.fromkeys(arches)),None,None)
        with self.assertRaisesRegex(RuntimeError, "private guest binaries"):
            ev.glenda_output(self.root, dict(reboot=dict.fromkeys(ev.ARCHES)), None, None)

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
        disk = lambda _, name: (self.root/"linux"/name.removeprefix("/opt/work/linux-out/arm64/")).read_bytes()
        with patch.object(ev.linux_product, "verify", side_effect=lambda *_: product.copy()), \
                patch.object(ev, "disk_cat", side_effect=disk):
            self.assertEqual(ev.linux_output(self.root, dict(arch="aarch64"), "disk"),
                             dict(report, version="6.12"))
            with patch.object(ev, "disk_cat", return_value=b"replaced"):
                with self.assertRaisesRegex(RuntimeError, "stopped work volume"):
                    ev.linux_output(self.root, dict(arch="aarch64"), "disk")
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
        for bad in (log[14:],log+b"WARNING",log+b"UNEXPECTED"):
            self.write("fsck",bad)
            with self.assertRaisesRegex(RuntimeError, "volume check"):
                ev.fsck(self.root/"fsck")


if __name__ == "__main__":
    unittest.main()
