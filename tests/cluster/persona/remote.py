"""Run a single Linux process across one owner and one remote executor."""
from contextlib import ExitStack
from pathlib import Path
import argparse
import json
import shutil
import struct
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from check import Guest, digest, require
from pair import HERE, TARGET, APP, Fabric, Deployment, copy_layer, inode_for_grant

ARCH="aarch64"


def build_worker(out, arch=ARCH):
    path=out/"worker"
    subprocess.run(["clang",f"--target={arch}-linux-gnu","-static","-nostdlib",
                    "-ffreestanding","-fno-stack-protector","-fno-pie","-fuse-ld=lld",
                    "-Os",*(["-mno-outline-atomics"] if arch=="aarch64" else []),f"-Wl,-T,{HERE/'remote.ld'},-z,max-page-size=4096",
                    "-o",path,HERE/"remote.c"],check=True)
    image=path.read_bytes()
    kind,flags,offset,va,_,size,mem=struct.unpack_from("<II5Q",image,64)
    require((kind,flags,offset,va)==(1,5,0,0x410000) and size==mem and size<=4096,"ELF layout")
    return image[:size].ljust(4096,b"\0")


def run(out, deploy, glenda, arch):
    text=build_worker(out, arch)
    ino=inode_for_grant(arch,out)
    base=TARGET/"alpine"/arch
    original=base/"system.ext4"
    require(digest(original)==json.loads((base/"system/manifest.json").read_text())["initial_sha256"],"fixture")
    for n in (1,2):
        root=out/f"controls-{n}"
        deploy.install(n,root,glenda)
        record=deploy.manifest(n)+struct.pack("<8Q",ino,1,0,2<<20,1,1,1,3)
        (root/"etc/glenda/persona.map").write_bytes(record)
        (root/"etc/glenda/worker.rx").write_bytes(text)
        with (out/f"build-{n}.log").open("xb") as log:
            subprocess.run([glenda,"--offline","--config",f"{arch}-linux","image",
                            "--dev-slice","--persona-fabric",root],stdout=log,stderr=log,check=True)
        image=TARGET/f"image/glenda-{arch}-alpine/release/{arch}/linux-fabric/dev-slice"
        dst=out/f"image-{n}"
        dst.mkdir()
        for f in ["glenda.img","boot.index","boot.apv"]:
            if (image/f).exists():
                shutil.copyfile(image/f,dst/f)
    with tempfile.TemporaryDirectory(dir=out) as tmp, ExitStack() as stack:
        def boot(n):
            layer=Path(tmp)/f"root-{n}.ext4"
            copy_layer(original,layer)
            if n==1:
                subprocess.run(["debugfs","-w","-f","-",layer],cwd=out,
                               input=b"write worker /worker\nset_inode_field /worker mode 0100755\n"
                                     b"write controls-1/etc/glenda/persona.map /grant\nset_inode_field /grant mode 0100600\n",
                               check=True)
            return stack.enter_context(Guest(arch,out/f"node-{n}",layer,out/f"image-{n}",
                        extra=deploy.qemu(n),cmdline="glenda.log=audit init=/worker"))
        a=boot(1)
        a.expect("GLENDA:REMOTE clone",60)
        b=boot(2)
        b.expect("GLENDA:REMOTE executor",60)
        a.expect("REMOTE PASS atomic=2048 heap=8192 tls=2 private=1 shared=1 offset=2 process=1 tcp=duplex",60)
        b.finish()
        a.finish()
        for n in (1,2):
            subprocess.run(["e2fsck","-fn",Path(tmp)/f"root-{n}.ext4"],check=True,stdout=subprocess.DEVNULL)
        count=b.serial.count(b"GLENDA:REMOTE syscall")
        require(count>=6 and (b"nr=202" if arch=="x86_64" else b"nr=98") in b.serial and (b"nr=60" if arch=="x86_64" else b"nr=93") in b.serial,"remote syscall execution")
        report=dict(epoch=deploy.epoch,arch=arch,remote_syscalls=count,transport="private-test-page")
        (out/"results.json").write_text(json.dumps(report,indent=2)+"\n")
        print(report)


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--glenda",type=Path,required=True)
    p.add_argument("--linux",type=Path,required=True)
    p.add_argument("--output",type=Path,required=True)
    p.add_argument("--arch", choices=("aarch64","x86_64","loongarch64","riscv64"),default=ARCH)
    args=p.parse_args()
    out=args.output.resolve()
    out.mkdir(parents=True,mode=0o700)
    (out/"linux").symlink_to(args.linux.resolve(),target_is_directory=True)
    subprocess.run(["bash",HERE.parent/"rnic/initrd.sh",out],check=True)
    app=out/"app"
    with app.open("xb") as f:
        f.truncate(APP)
    with Fabric(out) as peers:
        run(out,Deployment(out,peers.regions,app),args.glenda.resolve(),args.arch)
