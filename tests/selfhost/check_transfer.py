"""Host-only correctness and evidence checks. Never opens a Glenda volume."""
from transfer import ARCHES, HERE, build, compare, digest, require, samples
import re
import subprocess as sp
from pathlib import Path
from tempfile import TemporaryDirectory


def reject(function, data):
    try:
        function(data)
    except RuntimeError:
        return
    raise AssertionError("accepted bad record")


with TemporaryDirectory() as tmp:
    work = Path(tmp)
    sp.run(["clang","-O2","-Wall","-Wextra","-Werror","-std=c11",HERE/"transfer.c","-o",work/"host"],check=True)
    for j in range(4):
        text = sp.check_output(["./host"], cwd=work, timeout=15, text=True)
        result = samples(text)
        require(not (work/"transfer.data").exists(),"file leak")
    print("PASS Linux 4 x 50 timed batches")
    for bad in [text.replace("TR_OK dirty",""), text.replace("TR_OK 2",""),
                text.replace("TR_OK 3",""), text.replace("TR_TIME 0 0","TR_TIME 0 1"),
                text.replace("TR_TIME 0 0 128","TR_TIME 0 0 127"),
                re.sub("TR_TIME 9 4 128 [0-9]+","TR_TIME 9 4 128 0",text),
                text+"TR_PASS\n",text+"TR_FAIL\n",text.replace("TR_PASS","")]:
        reject(samples,bad)
    rows = [dict(version=v,serial=j,image=v,base="base",probe="probe",results=result)
            for j,v in enumerate("ABBA")]
    require(all(x==[0,0] for x in compare(rows).values()),"identity control")
    for key,value in [("image","bad"),("serial",0),("base","bad"),("probe","bad"),("version","A")]:
        reject(compare,[rows[0],{**rows[1],key:value},*rows[2:]])
    print("PASS 14 negative evidence checks")
    for arch in ARCHES:
        binary=work/arch
        build(arch,HERE/"transfer.c",binary)
        headers=sp.check_output(["llvm-readelf","-l",binary],text=True)
        require(f"/lib/ld-musl-{arch}.so.1" in headers, "wrong interpreter")
        print(arch,digest(binary))
