#!/usr/bin/env python3
"""Verify cmd/go actually selects the intended files through a linked GOROOT."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/gonative"))
import build  # noqa: E402


def main():
    go = os.environ.get("GO", "go")
    env = build.target_env("amd64")
    root = subprocess.check_output([go, "env", "GOROOT"], cwd=build.ROOT, env=env, text=True)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        alias = work / "linked go"
        alias.symlink_to(root.strip(), target_is_directory=True)
        with patch.dict(os.environ, GOROOT=str(alias), GOWORK=str(work / "missing.work"),
                        GOTOOLCHAIN="invalid"):
            for arch in build.ARCH.values():
                for smp in (False, True):
                    config = build.overlay(go, work / arch / str(smp), arch, smp)
                    for key in json.loads(config.read_text())["Replace"]:
                        Path(key).relative_to(alias / "src")
                    files = subprocess.check_output(
                        [go, "list", "-overlay", str(config), "-f", "{{.GoFiles}}", "runtime"],
                        text=True, cwd=build.ROOT, env=build.target_env(arch)).strip("[]\n").split()
                    if "glenda.go" not in files or ("glenda_smp.go" in files) != smp:
                        raise RuntimeError(f"wrong overlay for {arch}, smp={smp}")
                print(arch, "linked GOROOT OK")


if __name__ == "__main__":
    main()
