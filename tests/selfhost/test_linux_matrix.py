"""No QEMU, network, debugger or real artifacts. Exercise actual ELF and trace checks."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import linux_matrix as matrix
import test_products
import evidence

entry = matrix.entry


def save(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True)+"\n")
    return matrix.sha(path.read_bytes())


class LinuxMatrix(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.batch = self.base/"batch"
        self.runs = [self.fixture(i, guest) for i, guest in enumerate(k for k in matrix.GUEST_ARCH if k != "loongarch64")]
        smoke = patch.object(entry, "smoke", side_effect=self.fake_boot)
        self.boot = smoke.start()
        self.addCleanup(smoke.stop)
        nm = patch.object(entry.sp, "check_output", side_effect=self.symbols)
        nm.start()
        self.addCleanup(nm.stop)

    def fixture(self, i, guest):
        output = self.base/guest
        root = output/"synthetic"
        root.mkdir(parents=True)
        arch = matrix.GUEST_ARCH[guest]
        case = test_products.LinuxProduct()
        case.root = root
        case.sample(arch)
        with (root/".config").open("a") as out:
            print("# CONFIG_RANDOMIZE_BASE is not set", file=out)
        (root/".source-sha256").write_text(matrix.linux.SHA256+"\n")
        record = entry.product.verify(root, arch)
        sums = matrix.checksums(record)
        (root/"SHA256SUMS").write_bytes(sums)
        # Use the producer's actual export, product.json encoding and public
        # summary shape. The synthetic directory stands in for a stopped disk.
        (output/"build.log").write_bytes((matrix.linux.ARCHIVE+": OK\n").encode()+sums)

        def export(disk, folder, source, name):
            dest = folder/name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes((disk/name).read_bytes())
        with patch.object(evidence.rebuild, "export_file", side_effect=export):
            original = evidence.rebuild.extract_linux(root, output, guest)
        evidence.alpine.write(output/"product.json", original)
        row = dict(arch=guest, commit="f"*40, workload="linux", build_exit=0,
                   report=str(i)*64, serial=str(i+3)*64, log=evidence.digest(output/"build.log"),
                   git_log="a"*64, bootstrap="b"*64, before_fsck="c"*64, after_fsck="e"*64)
        builder = dict(format="glenda-builder-evidence-2", remote=matrix.REMOTE,
                       stopped_volume_rechecked=True, source_tree="e"*40, source_files=42,
                       attempts=[row], product=evidence.linux_output(output, row),
                       product_sha256=evidence.digest(output/"product.json"))
        path = output/"builder.json"
        return [output/"linux", path, save(path, builder)]

    def symbols(self, cmd, **kw):
        nm = "loongarch64-linux-gnu-nm" if cmd[2].parent.parent.name == "loongarch64" else "nm"
        self.assertEqual(cmd[:2], [nm, "-n"])
        offset = list(matrix.GUEST_ARCH).index(cmd[2].parent.parent.name)*0x100
        return "".join(f"{offset+i*4096:016x} T {name}\n" for i, name in enumerate(entry.STAGES, 1))

    def fake_boot(self, root, anchor, folder, arch):
        record = entry.inputs(root, anchor, arch)
        pcs = entry.addresses(entry.symbols(root, arch), arch)
        stages = [f"LINUX_STEP {name} {pc:#x}" for name, pc in pcs.items()]
        raw = ("private diagnostic line\n"+"\n".join(stages)+"\n").encode()
        folder.mkdir()
        (folder/"gdb.log").write_bytes(raw)
        record.update(stages=stages, trace_sha256=matrix.sha(raw), checksums_sha256=anchor,
                      mode=f"direct-{arch}-tcg-no-userspace")
        save(folder/"entry.json", record)

    def test_complete_and_offline_replay(self):
        result = matrix.matrix(self.runs, self.batch)
        public = (self.batch/"linux-public.json").read_bytes()
        self.assertEqual(set(result["boots"]), set(matrix.GUEST_ARCH) - {"loongarch64"})
        self.assertNotIn(str(self.base).encode(), public)
        self.assertNotIn(b"private diagnostic", public)
        self.assertEqual(matrix.matrix(self.runs[::-1], self.batch, replay_pin=matrix.sha(public)), result)
        self.assertEqual(self.boot.call_count, 3)

    def test_four_builders_are_explicit(self):
        runs = self.runs + [self.fixture(3, "loongarch64")]
        for bad, four in ((runs, False), (runs[1:], False), (runs[:-1], True), (runs[:-1]+runs[:1], True)):
            with self.assertRaises(ValueError):
                matrix.matrix(bad, self.batch, four_builders=four)
        self.boot.assert_not_called()
        result = matrix.matrix(runs, self.batch, four_builders=True)
        pin = matrix.sha((self.batch/"linux-public.json").read_bytes())
        self.assertEqual(set(result["boots"]), set(matrix.GUEST_ARCH))
        self.assertEqual(matrix.matrix(runs[::-1], self.batch, replay_pin=pin, four_builders=True), result)
        self.assertEqual(self.boot.call_count, 4)

    def test_bad_builders_never_launch(self):
        run = self.runs[-1]
        raw = run[1].read_bytes()
        for change in (lambda b: b.update(origin="host-preflight-only"),
                       lambda b: b.update(stopped_volume_rechecked=False),
                       lambda b: b.update(source_tree="d"*40),
                       lambda b: b.update(product_sha256="a"*64),
                       lambda b: b["attempts"][0].update(commit="a"*40),
                       lambda b: b["attempts"][0].update(build_exit=1),
                       lambda b: b["attempts"][0].update(workload="glenda"),
                       lambda b: b["product"].update(source_sha256="a"*64),
                       lambda b: b["product"]["sha256"].update(vmlinux="a"*64)):
            builder = json.loads(raw)
            change(builder)
            run[2] = save(run[1], builder)
            with self.assertRaises(ValueError):
                matrix.matrix(self.runs, self.batch)
        self.boot.assert_not_called()

    def test_interruption_requires_linked_resume(self):
        run = self.runs[-1]
        builder = json.loads(run[1].read_bytes())
        last = builder["attempts"][0]
        failed = dict(last, report="a"*64, serial="b"*64, build_exit=255,
                      interrupted=True, returncode=-9, stopped_fsck="c"*64)
        del failed["after_fsck"]
        builder["attempts"].insert(0, failed)
        last["recovered_from"] = failed["report"]
        run[2] = save(run[1], builder)
        matrix.prepare(self.runs)
        for change in (dict(recovered_from="f"*64), dict(interrupted=True),
                       dict(returncode=-9), dict(stopped_fsck="a"*64)):
            builder["attempts"][-1] = last | change
            run[2] = save(run[1], builder)
            with self.assertRaises(ValueError):
                matrix.prepare(self.runs)
        del last["recovered_from"]
        builder["attempts"][-1] = last
        run[2] = save(run[1], builder)
        with self.assertRaises(ValueError):
            matrix.prepare(self.runs)
        # A failed SSH command with a clean shutdown needs no recovery link.
        for key in ("interrupted", "returncode", "stopped_fsck"):
            del failed[key]
        run[2] = save(run[1], builder)
        matrix.prepare(self.runs)
        self.boot.assert_not_called()

    def test_missing_duplicate_mixed_or_unpinned(self):
        a, b, c = self.runs
        for runs in ([a, b], [a, b, b], [a, b, [a[0], c[1], c[2]]],
                     [a, b, [c[0], c[1], b[2]]]):
            with self.assertRaises(ValueError):
                matrix.prepare(runs)

    def test_replacing_both_files_and_local_checksums(self):
        root = self.runs[-1][0]
        with (root/".config").open("a") as out:
            print("# changed", file=out)
        record = entry.product.verify(root, matrix.GUEST_ARCH[root.parent.name])
        (root/"SHA256SUMS").write_bytes(matrix.checksums(record))
        with self.assertRaises(ValueError):
            matrix.matrix(self.runs, self.batch)
        self.boot.assert_not_called()

    def test_reject_host_only_summary(self):
        run = self.runs[0]
        run[2] = save(run[1], dict(origin="host-preflight-only", version="6.12", boots={}))
        with self.assertRaises(ValueError):
            matrix.prepare(self.runs)
        self.boot.assert_not_called()

    def test_wrong_pin_and_changed_trace(self):
        matrix.matrix(self.runs, self.batch)
        pin = matrix.sha((self.batch/"linux-public.json").read_bytes())
        with self.assertRaises(ValueError):
            matrix.matrix(self.runs, self.batch, replay_pin="a"*64)
        folder = self.batch/"riscv64"
        path = folder/"gdb.log"
        raw = path.read_bytes().replace(b"kernel_init 0x3", b"kernel_init 0x4")
        path.write_bytes(raw)
        record = json.loads((folder/"entry.json").read_bytes())
        record.update(trace_sha256=matrix.sha(raw), stages=raw.decode().splitlines()[1:])
        save(folder/"entry.json", record)
        with self.assertRaisesRegex(ValueError, "initialization PCs"):
            matrix.matrix(self.runs, self.batch, replay_pin=pin)
        self.assertEqual(self.boot.call_count, 3)


if __name__ == "__main__":
    unittest.main()
