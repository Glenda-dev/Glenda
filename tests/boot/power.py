"""Check S5 through a real ACPI board and reject an unknown OEM table ID."""
import argparse
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import time

from qemu_platform import check, firmware, kernel_args


def run(arch, image, out, unknown):
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        cmd = firmware(arch, image, tmp, 1) + kernel_args(verbose=True)
        if unknown:
            cmd[cmd.index("-machine") + 1] += ",x-oem-table-id=UNKNOWN"
        name = tmp / "control"
        cmd += ["-qmp", f"unix:{name},server=on,wait=on"]
        log = out / "serial.log"
        with log.open("wb") as serial, socket.socket(socket.AF_UNIX) as qmp, subprocess.Popen(
            cmd, stdin=subprocess.DEVNULL, stdout=serial, stderr=subprocess.STDOUT
        ) as proc:
            try:
                deadline = time.monotonic() + 90
                while not name.exists():
                    check(proc.poll() is None and time.monotonic() < deadline, f"QMP failed, see {log}")
                    time.sleep(0.05)
                qmp.settimeout(90)
                qmp.connect(str(name))
                with qmp.makefile("rb") as stream:
                    check("QMP" in json.loads(stream.readline()), "QMP greeting")
                    qmp.sendall(b'{"execute":"qmp_capabilities"}\n')
                    if unknown:
                        while b"GLENDA:PASS" not in log.read_bytes():
                            check(proc.poll() is None and time.monotonic() < deadline, f"boot failed, see {log}")
                            time.sleep(0.1)
                        time.sleep(1)
                        check(proc.poll() is None, "unrecognized firmware powered off")
                        qmp.sendall(b'{"execute":"quit"}\n')
                    for line in stream:
                        event = json.loads(line)
                        if event.get("event") == "SHUTDOWN":
                            break
                    else:
                        raise RuntimeError("missing shutdown event")
                (out / "event.json").write_text(json.dumps(event, indent=2) + "\n")
                check(proc.wait(timeout=10) == 0, "QEMU exit")
            finally:
                if proc.poll() is None:
                    proc.kill()
    lines = log.read_text(errors="replace").splitlines()
    power = [s for s in lines if s.startswith("GLENDA:POWER ")]
    check(lines.count("GLENDA:PASS") == 1 and not any("GLENDA:FAIL" in s for s in lines), "boot")
    check(len(power) == 1, "missing power policy")
    if unknown:
        check(power[0] == "GLENDA:POWER pm1a=0x0 sleep_pa=0x0 sleep_va=0x0", "unexpected register")
    elif arch == "x86_64":
        check(power[0] == "GLENDA:POWER pm1a=0x604 sleep_pa=0x0 sleep_va=0x0", "PM1a policy")
    else:
        check(power[0].startswith("GLENDA:POWER pm1a=0x0 sleep_pa=0x100e001c sleep_va="), "GED policy")
        va = int(power[0].split("=")[-1], 16)
        check(0xffffffffe1d00000 <= va < 0xffffffffe1e00000 and va % 4096 == 28, "GED alias")
    reason = "host-qmp-quit" if unknown else "guest-shutdown"
    check(event["data"] == {"guest": not unknown, "reason": reason}, f"wrong shutdown {event}")
    print(arch, power[0], reason)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=["x86_64", "loongarch64"], required=True)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--unknown", action="store_true")
    args = parser.parse_args()
    args.report.mkdir(parents=True)
    run(args.arch, args.image, args.report, args.unknown)
