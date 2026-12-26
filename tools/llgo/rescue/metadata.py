"""Reserve metadata before the partial link. Seal final section coordinates in place."""
import hashlib
import os
workers = os.getenv("GLENDA_WORKERS")=="yes"
from pathlib import Path
from struct import pack, unpack_from
import sys

mode, out, abi, name, role, rev, triple, llgo = sys.argv[1:]
contract = Path(abi).read_bytes()
assert contract[:4] == b"GMA1" and contract[12:14] == b"\x02\x02"
n, = unpack_from("<H", contract, 32)
assert name.encode() == contract[34:34+n]
v, = unpack_from("<H", contract, 34+n)
identity = contract[34:34+n] + contract[36+n:36+n+v]
desc_len = 128 + len(identity)
sha = lambda b: hashlib.sha256(b).digest()
if mode == "reserve":
    layout = next(line for line in Path(out+".ll").read_bytes().splitlines()
                  if line.startswith(b"target datalayout"))
    profile = b"\0".join([b"LLGo/rescue/1", rev.encode(), triple.encode(), layout,
        b"precise,stackless,noheap,slot=256,stack=65536,checkBounds,checkNil",
        sha(Path(llgo).read_bytes()), sha(Path(__file__).with_name("adapter.c").read_bytes())])
    Path(out+".profile").write_bytes(profile)
    Path(out+".S").write_text(f"""
.section .note.glenda,"",@note
.balign 8
.global glenda_note
glenda_note: .zero {24+((desc_len+7)//8)*8}
.section .rodata.glenda.meta,"a",@progbits
.balign 8
.global glenda_meta
glenda_meta: .zero {248+len(profile)}
.section .rodata.glenda.start,"a",@progbits
.balign 8
.global glenda_start
.hidden glenda_start
glenda_start: .zero {112 if workers else 80}
""")
    sys.exit(0)
assert mode == "seal"
profile = Path(out+".profile").read_bytes()
data = bytearray(Path(out).read_bytes())
typ, machine = unpack_from("<HH", data, 16)
assert typ == 1 and data[24:40] == bytes(16)
base, = unpack_from("<Q", data, 40)
size, count = unpack_from("<HH", data, 58)
assert size == 64
sections = [unpack_from("<IIQQQQIIQQ", data, base+size*i) for i in range(count)]
sym, = (s for s in sections if s[1] == 2)
names = sections[sym[6]][4]
symbols = {}
for i in range(sym[4], sym[4]+sym[5], 24):
    key, info, _, section, offset, length = unpack_from("<IBBHQQ", data, i)
    if info>>4:
        symbol = bytes(data[names+key:data.index(0, names+key)]).decode()
        assert section and symbol not in symbols
        symbols[symbol] = (section, offset)

def loc(key):
    s, o = symbols[key]
    return pack("<IIQ", s, 0, o)

def put(key, payload):
    s, o = symbols[key]
    start, capacity = sections[s][4:6]
    assert o == 0 and capacity == len(payload)
    assert data[start:start+capacity] == bytes(capacity)
    data[start:start+capacity] = payload

language = b"GLR1" + pack("<I", len(profile)) + loc("work") + sha(Path(out+".ll").read_bytes() + (Path(out+".workers.ll").read_bytes() if workers else b"")) + bytes(24) + profile
meta = (pack("<4sIII", b"GMM1", 1, 168+len(language), int(workers)) + loc("glenda_start") +
        bytes(16) + pack("<IIIIII", 0, 256, 64, 5, len(language), int(role)) + bytes(16) +
        b"".join(map(loc, ["prepare","activate","quiesce","drain","finish"])) + language)
put("glenda_meta", meta)
desc = (pack("<4sIIHBBQ", b"GMD1", 1, desc_len, machine, 2, 2, 1024) +
        sha(contract) + sha(profile) + loc("glenda_boot") +
        pack("<IIQHHI", symbols["glenda_meta"][0], len(meta), 0, n, v, 0) + identity)
note = pack("<III", 7, len(desc), 1) + b"Glenda" + bytes(6) + desc
put("glenda_note", note + bytes(-len(note)%8))
Path(out).write_bytes(data)
