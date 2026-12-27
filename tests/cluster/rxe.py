"""Test fixture for an isolated, explicitly approved Soft-RoCE data plane."""
import hashlib
import os
import platform
import shutil
import struct
from pathlib import Path

from fabric import APP, Deployment
from rnic.fabric import Fabric


class IsolatedRC:
    """Own the isolated adapter machines and sample their read-only counters."""

    def __init__(self, opts, directory):
        self.private_memory = getattr(opts, "private_memory", False)
        self.out = directory / "rxe"
        self.out.mkdir()
        self.report = opts.report / ("rxe-" + directory.name)
        self.report.mkdir(exist_ok=True)
        self.data = {"host": platform.uname()._asdict(), "nodes": {}, "phases": {}}
        for name in ["linux/arch/x86/boot/bzImage", "initrd"]:
            src = (opts.rxe / name).resolve(strict=True)
            with src.open("rb") as f:
                self.data[name] = hashlib.file_digest(f, "sha256").hexdigest()
            dest = self.out / name
            dest.parent.mkdir(exist_ok=True, parents=True)
            dest.symlink_to(src)
        self.nic = Fabric(self.out)

    def __enter__(self):
        try:
            self.nic.start()
            backing = None
            if not self.private_memory:
                backing = self.out / "application"
                with backing.open("xb") as f:
                    f.truncate(APP)
            self.deployment = Deployment(self.out, self.nic.regions, backing)
            self.data["app"] = {
                "participants": [] if self.private_memory else [1, 2],
                "size": 0 if self.private_memory else APP,
                "id": self.deployment.space.hex(),
            }
            for node, reg in self.nic.regions.items():
                self.data["nodes"][node] = {
                    "offset": reg["offset"], "bytes": reg["size"],
                    "id": self.deployment.identifier(Path(reg["path"])).hex(),
                }
            self.sample("start")
            return self
        except BaseException:
            self.close()
            raise

    def sample(self, name):
        # The RNIC exposes monotonic successful-completion counters. This
        # process neither writes a command word nor copies a client buffer.
        sample = {}
        for node in self.nic.vms:
            reg = self.nic.regions[node]
            lanes = {}
            with open(reg["path"], "rb") as mem:
                for idx in range(6):
                    peer = 1 + idx//2
                    if peer == node:
                        continue
                    address = reg["offset"] + 4096*(1+idx) + 16*8
                    counters = struct.unpack("<4Q", os.pread(mem.fileno(), 32, address))
                    lanes[f"{peer}.{idx%2}"] = dict(zip(("send","recv","write","read"), counters))
            sample[node] = {"lanes":lanes, "ethernet":self.nic.stats(node)}
        self.data["phases"][name] = sample
        return sample

    def active(self):
        current = self.sample("active")
        for node, info in current.items():
            before = self.data["phases"]["start"][node]
            if any(info["ethernet"][k] <= before["ethernet"][k] for k in ("tx_packets", "rx_packets")):
                raise RuntimeError(f"node {node} has no Ethernet data")
            if any(not (lane["send"] and lane["recv"]) for lane in info["lanes"].values()):
                raise RuntimeError(f"an RC QP on node {node} did not carry bidirectional traffic")
            for name, lane in info["lanes"].items():
                if name.endswith(".1") and not (lane["write"] and lane["read"]):
                    raise RuntimeError(f"missing RDMA on node {node} lane {name}")

    def stop_source(self):
        self.sample("before-stop")
        self.nic.stop(1)
        self.data["source_adapter_stopped"] = True

    def close(self):
        self.nic.close()
        for log in self.out.glob("*.log"):
            shutil.copyfile(log, self.report/log.name)

    def __exit__(self, *exc):
        self.close()
