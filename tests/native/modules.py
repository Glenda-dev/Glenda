#!/usr/bin/env python3
"""Recheck the three real Nginx module launches and the NOLOAD alias fixture."""
import argparse
import json
from pathlib import Path
import re

from system import PLATFORMS, digest
from qemu_platform import check

CASES = {
    "matching": (0, b"test is successful"),
    "previous": (1, b"version 1030008 instead of 1030009", b"test failed"),
    "outside": (1, b"/tmp/ngx_version_probe.so", b"No such file or directory", b"test failed"),
    "tls": (0, b"GLENDA:THREAD started"),
}


def collect(root):
    kernels, runs = set(), {}
    for case, (status, *wanted) in CASES.items():
        build = (root / f"{case}-build.log").read_text()
        kernel, = re.findall(r"4 ISA\(s\), kernel FatELF SHA-256 ([a-f0-9]{64})", build)
        kernels.add(kernel)
        folder = root / f"{case}-run"
        report = folder / "native.json"
        data = json.loads(report.read_bytes())
        check(not data.get("errors") and set(data["boots"]) == set(PLATFORMS)
              and digest(root / f"{case}-media/glenda.img") == data["esp_sha256"], case)
        data["report_sha256"] = digest(report)
        runs[case] = data
        if case != "tls":
            config = root / case / "usr/local/nginx/conf/nginx.conf"
            directory = "tmp" if case == "outside" else "lib"
            check(config.read_text().startswith(f"load_module /{directory}/ngx_version_probe.so;\n"), case)
            data["config_sha256"] = digest(config)
        for arch, record in data["boots"].items():
            log = folder / f"{arch}.log"
            raw = log.read_bytes()
            check(digest(log) == record["log_sha256"] and record["status"] == status
                  and record["interpreter"] and all(s in raw for s in wanted)
                  and f"GLENDA:NATIVE EXIT status={status} ".encode() in raw, log)
            stage = root / case / arch
            record["interpreter_sha256"] = digest(stage / "lib/ld-glenda.so.1")
            record["binary_sha256"] = digest(stage / "init")
            reference = runs["matching"]["boots"][arch]
            check(record["interpreter_sha256"] == reference["interpreter_sha256"], arch)
            if case != "tls":
                module = digest(stage / "lib/ngx_version_probe.so")
                record["module_sha256"] = module
                check(record["binary_sha256"] == reference["binary_sha256"]
                      and (module != reference["module_sha256"]) == (case == "previous"), arch)
    kernel, = kernels
    check(runs["matching"]["config_sha256"] == runs["previous"]["config_sha256"], "version pair")
    return dict(kernel_sha256=kernel, cases=runs)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    print(json.dumps(collect(parser.parse_args().root), indent=2, sort_keys=True))
