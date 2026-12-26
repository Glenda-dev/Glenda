"""Write GMD1 and GMM1 to the linked carrier. Only reserved bytes may change."""
import hashlib
from pathlib import Path
from struct import pack, unpack_from
import sys

action, output, abi, mode, rev, triple, llgo = sys.argv[1:]
kernel = mode == "kernel"
contract = Path(abi).read_bytes()
assert contract[:4] == b"GMA1" and contract[12:14] == bytes([2, 2 if kernel else 1])
n, = unpack_from("<H", contract, 32)
name = contract[34:34+n]
assert name == b"chimera" or kernel and name == b"partition"
v, = unpack_from("<H", contract, 34+n)
identity = contract[34:34+n] + contract[36+n:36+n+v]
desc_len = 128 + len(identity)
sha = lambda data: hashlib.sha256(data).digest()
cap_limit = 1 if name == b"partition" else 5 if kernel else 6
if action == "reserve":
    layout = next(line for line in Path(output+".ll").read_bytes().splitlines()
                  if line.startswith(b"target datalayout"))
    profile = b"\0".join([b"LLGo/" + name + b"/1", mode.encode(), rev.encode(), triple.encode(), layout,
                           b"precise,stackless,noheap,stack=65536,bounds=trap,nil=trap",
                           sha(Path(llgo).read_bytes()), sha(Path(__file__).with_name("adapter.c").read_bytes())])
    Path(output+".profile").write_bytes(profile)
    note = "" if kernel else "a"
    def reserve(name, size, section):
        return f"""
.section {section}
.balign 8
.global {name}
.hidden {name}
{name}: .zero {size}
"""
    script = reserve("glenda_note", 24+((desc_len+7)//8)*8, f'.note.glenda,"{note}",@note')
    script += reserve("glenda_meta", (248 if kernel else 168)+len(profile), '.rodata.glenda.meta,"a",@progbits')
    script += reserve("glenda_start", 80+32*cap_limit, '.rodata.glenda.start,"a",@progbits')
    if not kernel:
        script += reserve("glenda_table", 48, '.rodata.glenda.table,"a",@progbits')
    Path(output+".S").write_text(script)
    sys.exit(0)
assert action == "seal"
profile = Path(output+".profile").read_bytes()
data = bytearray(Path(output).read_bytes())
typ, machine = unpack_from("<HH", data, 16)
assert typ == (1 if kernel else 3)
base, = unpack_from("<Q", data, 40)
size, count = unpack_from("<HH", data, 58)
assert size == 64
sections = [unpack_from("<IIQQQQIIQQ", data, base+size*i) for i in range(count)]
sym, = (s for s in sections if s[1] == 2)
names = sections[sym[6]][4]
symbols = {}
for i in range(sym[4], sym[4]+sym[5], 24):
    key, info, _, section, offset, length = unpack_from("<IBBHQQ", data, i)
    symbol = bytes(data[names+key:data.index(0, names+key)]).decode()
    if symbol.startswith("glenda_") or symbol in ("work","prepare","activate","quiesce","drain","finish"):
        assert section and symbol not in symbols
        symbols[symbol] = (section, offset)

def loc(key):
    s, o = symbols[key]
    return pack("<IIQ", s if kernel else 0, 0, o)

def put(key, payload):
    s, o = symbols[key]
    addr, off, capacity = sections[s][3:6]
    start = off + o - addr
    assert 0 <= o-addr <= capacity-len(payload)
    assert data[start:start+len(payload)] == bytes(len(payload))
    data[start:start+len(payload)] = payload

hooks = ["prepare","activate","quiesce","drain","finish"] if kernel else []
language = b"GLC1" + pack("<I",len(profile)) + (loc("work") if kernel else bytes(16))
language += sha(Path(output+".scalar.ll").read_bytes()) + bytes(24) + profile
meta = (pack("<4sIII", b"GMM1", 1, 88+16*len(hooks)+len(language), cap_limit) +
        loc("glenda_start") + bytes(16) +
        pack("<IIIIII", 0, 256 if kernel else 0, 64 if kernel else 0, len(hooks), len(language), 0) +
        (bytes(16) if kernel else loc("glenda_table")) +
        b"".join(map(loc, hooks)) + language)
put("glenda_meta", meta)
if not kernel:
    put("glenda_table", pack("<4sIII", b"GHT1", 1, 48, 0) + sha(profile))
desc = (pack("<4sIIHBBQ", b"GMD1", 1, desc_len, machine, 2, 2 if kernel else 1, 1024 if kernel else 0) +
        sha(contract) + sha(profile) + loc("glenda_boot") +
        pack("<IIQHHI", symbols["glenda_meta"][0] if kernel else 0, len(meta), symbols["glenda_meta"][1], n, v, 0) + identity)
note = pack("<III", 7, len(desc), 1) + b"Glenda" + bytes(6) + desc
put("glenda_note",note+bytes(-len(note)%8))
Path(output).write_bytes(data)
