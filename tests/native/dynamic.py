"""Run actual target ELF code in a QEMU user-mode unit fixture.

The test replaces Invoke at link time. It is neither a Glenda boot nor evidence
of working page protection, a target HTTP service or a running thread pool.
"""
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
RELATIVE = {62: 8, 183: 1027, 243: 3, 258: 3}


def words(*args):
    return struct.pack("<" + "Q" * len(args), *args)


def image(path, bias, section, asm, args):
    raw = Path(path).read_bytes()
    machine = struct.unpack_from("<H", raw, 18)[0]
    entry, ph, sh = struct.unpack_from("<QQQ", raw, 24)
    count = struct.unpack_from("<H", raw, 56)[0]
    reloc = {}
    if section == "ld":
        for i in range(struct.unpack_from("<H", raw, 60)[0]):
            _, kind, _, _, start, size = struct.unpack_from("<II4Q", raw, sh + 64*i)
            if kind == 4:
                for j in range(start, start+size, 24):
                    dest, code, value = struct.unpack_from("<QQq", raw, j)
                    if code == RELATIVE[machine]:
                        reloc[dest] = bias+value
    for i in range(count):
        kind, flags, offset, va, _, size, mem, _ = struct.unpack_from("<II6Q",raw,ph+56*i)
        if kind != 1 or not mem:
            continue
        name = f"{section}{i}"
        data = bytearray(raw[offset:offset+size])
        data.extend(bytes(mem-size+(-(va+mem) % 4096)))
        for dest in list(reloc):
            if va <= dest and dest+8 <= va+mem:
                assert flags & 2
                struct.pack_into("<Q",data,dest-va,reloc.pop(dest))
        Path(name).write_bytes(data)
        perms = "a" + ("x" if flags&1 else "") + ("w" if flags&2 else "")
        assert perms != "axw"
        asm.append(f'.section {name},"{perms}"\n.incbin "{name}"')
        args.append(f"--section-start={name}={bias+va:#x}")
    assert not reloc
    return bias+entry, bias+ph, count


def boot(profile):
    args = [["native-start"], ["nginx","-V"], ["/bin/busybox","ash","-c","n=20; echo Glenda-$((n+22))"]][profile] if profile<3 else ["files"]
    services = [
        ("rt.images","runtime.Images"), ("rt.threads","runtime.Threads"),
        ("unix.process","unix.Process"), ("unix.clock","unix.Clock"),
        ("unix.files","unix.Files"), ("unix.memory","unix.Memory"),
    ]
    data = bytearray(words(0x31414e47,1,0x6000000,7,0x4000000,0x1000000,len(args),len(services)))
    strings = bytearray()
    table = 64 + 8*len(args) + 24*len(services)
    def put(name):
        data.extend(struct.pack("<II",table+len(strings),len(name)))
        strings.extend(name.encode()+b"\0")
    for name in args:
        put(name)
    for h,(name,proto) in enumerate(services,1):
        put(name)
        put("glenda."+proto+"@1.0.0")
        data.extend(words(h))
    return data+strings


def run(*args):
    subprocess.run(args, check=True, timeout=30)


def test(out):
    arch=(out/"sysroot/arch").read_text().strip()
    cc=["clang",f"--target={arch}-unknown-glenda","-ffreestanding","-Os","-c"]
    if arch=="riscv64":
        cc.extend(["-march=rv64gc","-mabi=lp64d"])
    run(*cc,"-DPEER","-fPIC",HERE/"dynamic.c","-o","peer.o")
    run(*cc,HERE/"dynamic.c","-o","setup.o")
    run(*cc,"-D_start=target_entry",HERE/"fixture.S","-o","entry.o")
    objects=sorted(p for p in (out/"musl/obj").rglob("*.lo"))
    run("ld.lld","-shared","-Bsymbolic-functions","--gc-sections","--no-undefined",
        "-z","now","-z","relro","-soname","libc.so","-e","_dlstart","-o","test.so",
        *objects,"peer.o",out/"libbridge.a","--exclude-libs","libbridge.a")
    apps = [out/"dynamic",out/"nginx/objs/nginx"]
    if (out/"busybox/busybox_unstripped").exists():
        apps.append(out/"busybox/busybox_unstripped")
    os.environ["GLENDA_SYSROOT"]=str(out/"sysroot")
    run(HERE.parent.parent/"tools/native/cc",HERE/"files.c","-o","files")
    profiles=list(enumerate(apps))+[(3,Path("files"))]
    for profile, app in profiles:
        asm=[]
        args=[]
        entry,ph,n=image(app,0x400000,"main",asm,args)
        ld,ldph,ldn=image("test.so",0x2000000,"ld",asm,args)
        _,dph,dn=image(out/"sysroot/lib/libprobe.so",0x3000000,"probe",asm,args)
        gna=boot(profile)
        info=words(1,0x400000,ph,entry,0x2000000,ldph,n+(ldn<<32),0)
        info+=words(1234,0x3000000,dph,dn,0,0,0,0,profile,len(gna))
        Path("info").write_bytes(info)
        Path("boot").write_bytes(gna)
        asm.append('.section windows,"aw"\n.space 36864\n.incbin "info"\n.org 196608\n.incbin "boot"')
        asm.append('.section heap,"aw",@nobits\n.space 50331648')
        Path("image.s").write_text("\n".join(asm)+"\n")
        run(*cc,"image.s","-o","image.o")
        run("ld.lld","-static","--image-base=0x10000","-Ttext=0x110000","-e","fixture",
            "--section-start=windows=0x20000","--section-start=heap=0x4000000","--no-relax",
            f"--defsym=target_entry={ld}",*args,"-o","test","entry.o","setup.o","image.o")
        run(f"qemu-{arch}","test")
        print(arch,app.name,"target code passed against fixture")


if __name__=="__main__":
    import os
    build=Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as d:
        os.chdir(d)
        test(build)
