"""Package prelinked AArch64 flat images and record exact KHP1 provenance."""
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys

prefix = Path(sys.argv[1])
hosted = prefix.name == "hosted"
elf = prefix.with_suffix(".elf")
symbols = {}
for line in subprocess.check_output(["llvm-nm", elf], text=True).splitlines():
    fields = line.split()
    if len(fields) == 3:
        symbols[fields[2]] = int(fields[0], 16)
base = symbols["image_base"]
rx, bind, rw, tls, end = (symbols[n] - base for n in
                          ("__rx_end", "__bind", "__rw", "__tls", "__stack_top"))
if symbols["hosted_entry" if hosted else "_start"] != base:
    raise ValueError("entry does not occupy the first instruction")
flat = prefix.with_suffix(".bin").read_bytes()
if not 0 < rx < bind < rw < len(flat) <= tls < end <= 0x1F800000:
    raise ValueError("bad VM1 adapter segment bounds")
if rx > 2 << 20:
    raise ValueError("fixture exceeds the approved RX reservation")
prefix.with_suffix(".rx").write_bytes(struct.pack("<Q", rx))
# The read-only segment reserves a KHS1 page after static data. The KHB1
# copy starts 1024 bytes into this page. The RW segment includes empty TLS.
blob = bytearray(4096)
blob.extend(flat)
struct.pack_into("<4sHHHHB3x", blob, 0, b"KHP1", 1, 0, 183, 3 if hosted else 2, 12)
fields = (65536, tls-rw, 4096, bind-rx, 1024, 1 << 10) if hosted else (0, 0, 0, 0, 0, 1 << 11)
struct.pack_into("<8Q", blob, 16, len(blob), 0, *fields)
for i, (start, size, memory) in enumerate(((0, rx, rx), (rx, bind-rx, rw-rx),
                                          (rw, len(flat)-rw, end-rw))):
    struct.pack_into("<4Q", blob, 80+32*i, base+start, 4096+start, size, memory)
prefix.with_suffix(".khp").write_bytes(blob)
record = {
    "workload": "XNU Mach scheduler port" if os.getenv("KHI_MACH")=="1" else "KHI interoperability fixture",
    "slow_records": 64,
    "remap": os.getenv("KHI_REMAP") == "1",
    "simd": os.getenv("KHI_SIMD") == "1",
    "idle_test": os.getenv("KHI_IDLE_TEST") == "1",
    "common_rx": os.getenv("KHI_COMMON_RX") == "1",
    "late": os.getenv("KHI_LATE") == "1",
    "rebind": os.getenv("KHI_REBIND") == "1",
    "preempt": os.getenv("KHI_PREEMPT") == "1",
    "producers": os.getenv("KHI_PRODUCERS") == "1",
    "disorder": os.getenv("KHI_DISORDER") == "1",
    "exports": os.getenv("KHI_CHANNELS") == "1",
    "ring_wrap": os.getenv("KHI_WRAP") == "1",
    "linked_hook_objects": int(sys.argv[2]),
    "backend": "hosted" if hosted else "hardware",
    "entry": hex(base),
    "rx_bytes": rx,
    "flat_bytes": len(flat),
    "flat_sha256": hashlib.sha256(flat).hexdigest(),
    "khp_bytes": len(blob),
    "khp_sha256": hashlib.sha256(blob).hexdigest(),
}
prefix.with_suffix(".json").write_text(json.dumps(record, indent=2) + "\n")
