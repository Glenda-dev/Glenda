"""Offline regression checks. No network, QEMU or staging roots required."""

from contextlib import contextmanager
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import bench


class TestBench(unittest.TestCase):
    def test_latency(self):
        self.assertEqual(
            bench.percentiles(range(100, 0, -1)), {"50": 50, "95": 95, "99": 99, "100": 100}
        )
        self.assertEqual(bench.percentiles([12, 9])["99"], 12)

    def test_separate_clocks(self):
        log = (
            b"GLENDA:WEB retired pid=3 tid=4 logical_exit=false\n"
            b"GLENDA:MOVE source retired without exit elapsed_ns=125\n"
            b"GLENDA:COST node=1 staged=4096 pause_ns=420\n"
        )
        metrics = bench.source_metrics(log)
        self.assertEqual(metrics["by_tid_ns"], {"4": 125})
        self.assertEqual(metrics["storage_totals"]["pause_ns"], 420)
        events = [
            dict(stage=stage, connection=name, client_ns=10 * i)
            for i, (stage, name) in enumerate(
                [
                    ("prefix", "original"),
                    ("request", "concurrent"),
                    ("response", "concurrent"),
                    ("in_flight", "original"),
                    ("supervisor", None),
                    ("resumed", "original"),
                    ("response", "original"),
                ]
            )
        ]
        events[4]["acknowledgement"] = {"source_stop_ns": 35}
        transition = bench.transition(events)
        self.assertEqual(transition["client_barrier_ns"], 10)
        self.assertEqual(transition["paused_read_ns"], 50)
        events[4]["acknowledgement"]["source_stop_ns"] = 44
        with self.assertRaisesRegex(RuntimeError, "clock order"):
            bench.transition(events)

    def test_disconnect(self):
        @contextmanager
        def connect(timeout):
            yield SimpleNamespace(sock=SimpleNamespace(getsockname=lambda: ("localhost", 1)))

        def request(c):
            c.sock = None
            return {}

        with self.assertRaisesRegex(RuntimeError, "lost HTTP"):
            bench.batch(connect, request, 1, 1, 3, False)

    def test_admissions(self):
        log = b"GLENDA:NGINX registered peer=2 tid=4 epoch=1 serial=2 target=46 method=1\n"
        with self.assertRaisesRegex(RuntimeError, "duplicate"):
            bench.registrations(log + log)
        self.assertEqual(bench.registrations(log)["by_target"], {"46": 1})

    def test_prefix(self):
        log = b"GLENDA:NGINX accept pid=3 tid=3 tcp=1 fd=3 peer=a\n"
        op = b"GLENDA:NGINX F12 pid=3 tid=4 fd=1 object=2 inode=3 offset=0 bytes=3 tcp=1 errno=0\n"
        sample = dict(samples=[dict(seq=0, endpoint="a")], bytes=3, requests=1, connections=1)
        retry = op.replace(b"bytes=3", b"bytes=0").replace(b"errno=0", b"errno=11")
        row = bench.account(log + retry + op, sample, 3, True, False)
        self.assertEqual(row["again"], 1)
        self.assertEqual(row["copy"]["provider_staged_bytes_lower_bound"], 3)
        for bad in (
            log + op + op,
            log + op.replace(b"offset=0", b"offset=1"),
            log + op.replace(b"tcp=1", b"tcp=2"),
            op,
        ):
            with self.assertRaises(RuntimeError):
                bench.account(bad, sample, 3, True, False)

    def test_snapshot(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            opts = SimpleNamespace(
                report=folder,
                web_root=folder,
                web=4,
                arch="test",
                timeout=1,
                profile=0,
                dev_slice=True,
                debug=False,
                bench=2,
                bench_concurrency=1,
            )
            config = folder / "usr/local/nginx/conf/nginx.conf"
            config.parent.mkdir(parents=True)
            config.write_bytes(b"thread_pool files threads=2;")
            (folder / "test").mkdir()
            (folder / "test/init").touch()
            logs = {i: folder / f"fresh-{i}.log" for i in (1, 2, 3)}
            for i, path in logs.items():
                path.write_bytes(b"GLENDA:FORK original\n" if i == 1 else b"original\n")
            guests = SimpleNamespace(opts=opts, machine={}, phase="fresh", logs=logs)
            trial = dict(
                arch="test", qemu="test", nginx=dict(sendfile=False, prefix=0), esp={"fresh": {}}
            )
            (folder / "membership.json").write_text(json.dumps(trial))
            ids = iter(range(1, 100))

            def log(line):
                with logs[2].open("a") as out:
                    print("GLENDA:NGINX", line, file=out)

            @contextmanager
            def connect(timeout):
                flow = next(ids)
                log(f"accept pid=3 tid=3 tcp={flow} fd=3 peer=local:{flow}")
                yield SimpleNamespace(
                    sock=SimpleNamespace(getsockname=lambda: ("local", flow), fileno=lambda: 3)
                )

            def request(c):
                log(f"F9 pid=3 tid=4 fd=1 object={next(ids)} inode=3 offset=0 bytes=1 errno=0")
                return dict(etag="tag", bytes=1, sha256=bench.sha(b"x"), latency_us=0, status=200)

            def fence(*args):
                return logs[1].read_bytes(), logs[2].read_bytes(), 0, 0

            with patch("bench.print", create=True):
                bench.measure(guests, trial, connect, request, b"x", fence)
            bench.finish(opts)
            self.assertEqual(logs[2].read_bytes(), b"original\n")
            with patch("web_trace.check"):
                result = bench.summarize(folder, [])
                self.assertEqual(result["batches"]["keepalive"]["connections"], 1)
                self.assertEqual(result["batches"]["small_fresh"]["connections"], 2)
                (folder / "bench-load/fresh-2.log").write_bytes(b"original\n")
                with self.assertRaisesRegex(RuntimeError, "log window"):
                    bench.summarize(folder, [])


if __name__ == "__main__":
    unittest.main()
