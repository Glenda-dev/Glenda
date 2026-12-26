"""Decode a built rescue package independently, then rebuild via the check CLI."""
import argparse
import hashlib
from pathlib import Path
import struct
import subprocess
import tempfile

ISA = {62:"x86_64",183:"aarch64",243:"riscv64",258:"loongarch64"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def field(data, pos, fmt="I"):
    return struct.unpack_from("<"+fmt, data, pos)[0]


def decode(product, out):
    raw = (product / "boot.index").read_bytes()
    kernel = (product / "kernel.fatelf").resolve()
    dev = field(raw, 12)
    assert raw[:8] == b"GMI1\1\0\0\0" and len(raw) == field(raw,8)
    assert dev in (0,1) and struct.unpack_from("<4I",raw,16)==(2,2,0,0)
    assert digest(kernel.read_bytes()) == raw[32:64].hex()
    doc = f'''index-id=1
kernel="{kernel}"
kernel-sha256="{raw[32:64].hex()}"
index-sha256="{digest(raw)}"
development={"true" if dev else "false"}
minimal=false
features=1024
'''
    offset = 64
    contracts = {}
    for expected in ("execution","memory"):
        mid, size, length = struct.unpack_from("<IIQ",raw,offset)
        name = f"m{mid:07}.fat"
        fat = (product/name).read_bytes()
        assert length == len(fat) and digest(fat) == raw[offset+16:offset+48].hex()
        (out/name).write_bytes(fat)
        abi = raw[offset+80:offset+80+size]
        assert abi[:8] == b"GMA1\1\0\0\0" and size == field(abi,8)
        assert digest(abi)==raw[offset+48:offset+80].hex()
        package=abi[34:34+field(abi,32,"H")].decode()
        assert package == expected
        contracts[package] = abi
        doc += f'''[[module]]
id={mid}
name="{package}"
mode="kernel"
file="{name}"
file-sha256="{digest(fat)}"
record-sha256="{digest(abi)}"
'''
        machines = [183] if dev else list(ISA)
        assert fat[:6]==b"\xfa\x70\x0e\x1f\1\0" and field(fat,6,"H")==len(machines)
        for i,em in enumerate(machines):
            machine,osabi,version,bits,endian,z,start,n=struct.unpack_from("<HBBBBHQQ",fat,8+i*24)
            assert (machine,bits,endian,z)==(em,2,1,0)
            obj = fat[start:start+n]
            assert len(obj)==n and obj[:4]==b"\x7fELF" and struct.unpack_from("<HH",obj,16)==(1,em)
            d = obj.index(b"GMD1\1\0\0\0")
            m = obj.index(b"GMM1\1\0\0\0")
            language = obj[m+168:m+field(obj,m+8)]
            assert language[:4] == b"GLR1" and field(language,4)==len(language)-80
            runtime = language[80:]
            assert obj[d+24:d+56].hex()==digest(abi) and obj[d+56:d+88].hex()==digest(runtime)
            file=f"{package}-{em}.runtime"
            (out/file).write_bytes(runtime)
            doc += f'''[[module.slice]]
target="{ISA[em]}"
osabi={osabi}
version={version}
flags={field(obj,48)}
runtime="{file}"
runtime-sha256="{digest(runtime)}"
language-sha256="{digest(language)}"
'''
        offset += 80+size
    for package in contracts:
        num,mid,role,flags,count,plan=struct.unpack_from("<IIHHIQ",raw,offset)
        doc+=f'''[[instance]]
number={num}
package="{package}"
role={role}
flags={flags}
threads={count}
plan={plan}
'''
        offset+=24
    assert offset==len(raw)
    return doc,raw,contracts


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("product",type=Path)
    parser.add_argument("--glenda",type=Path,required=True)
    args=parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        out=Path(tmp)
        doc,raw,contracts=decode(args.product,out)
        path=out/"inspection.toml"
        cmd=[args.glenda,"--config","aarch64-uefi-rescue","--offline","check","--assembly",path]
        path.write_text(doc)
        published=out/"evidence"
        subprocess.run([*cmd,"--contracts",published],check=True)
        assert (published/"boot.index").read_bytes()==raw
        for name,abi in contracts.items():
            assert (published/"packages"/name/"kernel/module.abi").read_bytes()==abi
        def reject(candidate):
            assert candidate!=doc
            path.write_text(candidate)
            result=subprocess.run(cmd,capture_output=True)
            assert result.returncode>0 and b"panicked" not in result.stderr,result
        reject(doc.replace(digest(raw),"00"*32))
        reject(doc.replace("features=1024","features=0"))
        reject(doc.replace("threads=1","threads=2",1))
        reject(doc.replace('mode="kernel"','mode="user"',1))
        # Recompute delivery hash and drop the optional expected index.
        # The module kind alone must reject this ELF as a kernel module.
        mod=out/"m0000002.fat"
        fat=bytearray(mod.read_bytes())
        old=digest(fat)
        struct.pack_into("<H",fat,field(fat,16,"Q")+16,3)
        mod.write_bytes(fat)
        reject(doc.replace(old,digest(fat)).replace(f'index-sha256="{digest(raw)}"',''))
        print("Rescue GMI1/GMA1 round trip and five rejection cases passed")


if __name__=="__main__":
    main()
