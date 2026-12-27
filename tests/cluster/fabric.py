"""Trusted QEMU placement inputs for the isolated three-node fixture."""
import hashlib
from pathlib import Path
import secrets
import struct
import subprocess
import tempfile

APP = 256 << 20
NIC = 2 << 20
MACHINES = [(62,"x86_64"),(183,"aarch64"),(243,"riscv64"),(258,"loongarch64")]


def identity(path):
    st = path.stat()
    if not path.is_file() or "," in str(path):
        raise ValueError("expected a regular QEMU backend file")
    return (st.st_dev,st.st_ino,st.st_size)


class Deployment:
    def __init__(self, directory, regions, app_backing):
        self.directory = Path(directory).resolve()
        self.directory.mkdir(parents=True, exist_ok=True)
        self.nics = {int(k):(Path(v["path"]).resolve(),v["offset"],v["size"]) for k,v in regions.items()}
        self.app = Path(app_backing).resolve() if app_backing is not None else None
        self.epoch = secrets.randbits(63) or 1
        self.files = {p:identity(p) for p in [self.app,*(v[0] for v in self.nics.values())] if p is not None}
        if (set(self.nics)!={1,2,3} or len(set(self.files.values())) != 3 + int(self.app is not None)
                or self.app is not None and self.files[self.app][2]!=APP):
            raise ValueError("expected independent NICs and a distinct backing when present")
        self.space = self.identifier(self.app) if self.app is not None else secrets.token_bytes(16)
        for p,off,size in self.nics.values():
            if size!=NIC or off<0 or off%NIC or off+size>self.files[p][2]:
                raise ValueError("invalid RNIC export")
        self.memory=None

    def check(self):
        if any(identity(p)!=info for p,info in self.files.items()):
            raise RuntimeError("backing changed during assembly")

    def identifier(self, path):
        return hashlib.sha256(struct.pack("<4Q",self.epoch,*self.files[path])).digest()[:16]

    def manifest(self,node):
        self.check()
        path,off,size=self.nics[node]
        header=struct.pack("<4sIIIQQ",b"GFQ1",1,128,1 if self.app is None else 2,node,self.epoch)
        nic=struct.pack("<QQQQ16s",8,1<<(node-1),off,size,self.identifier(path))
        app=struct.pack("<QQQQ16s",9,3,0,APP,self.space) if node!=3 and self.app is not None else bytes(48)
        return header+nic+app

    def qemu(self,node):
        self.check()
        path,off,size=self.nics[node]
        args=[]
        devices=[(8,path,off,size)]
        if node!=3 and self.app is not None:
            devices.append((9,self.app,0,APP))
        for slot,p,o,n in devices:
            args.extend(["-object",f"memory-backend-file,id=bar{slot},mem-path={p},offset={o},size={n},share=on",
                         "-device",f"ivshmem-plain,memdev=bar{slot},addr=0x{slot:x}"])
        return args

    def install(self,node,root,glenda):
        root=Path(root)
        etc=root/"etc/glenda"
        etc.mkdir(parents=True,exist_ok=True)
        (etc/"fabric.bin").write_bytes(self.manifest(node))
        if node==3:
            return
        if self.app is None:
            (etc/"private-space").write_bytes(self.space)
            return
        if self.memory is None:
            self.memory=build_memory(glenda)
        lib=root/"lib/glenda"
        lib.mkdir(parents=True,exist_ok=True)
        for name,data in self.memory.items():
            (lib/name).write_bytes(data)


def build_memory(glenda):
    # Work in the same tree the caller is building. LLGo uses the pinned
    # offline compiler and its own already-reviewed module declaration.
    checkout=Path.cwd()
    target=checkout/"target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target,prefix="fabric-") as tmp:
        d=Path(tmp)
        subprocess.run([str(glenda),"--config","aarch64-uefi-rescue","--offline","check",
                        "--contracts",str(d/"contracts")],check=True)
        abi=d/"contracts/packages/memory/kernel/module.abi"
        subprocess.run(["bash","tools/llgo/resolve.sh","--offline"],check=True)
        fat=bytearray(8+24*4)
        struct.pack_into("<IHBB",fat,0,0x1f0e70fa,1,4,0)
        for i,(machine,isa) in enumerate(MACHINES):
            out=d/(isa+".elf")
            subprocess.run(["bash","tools/llgo/rescue/build.sh",isa,str(out),"memory",str(abi)],check=True)
            image=out.read_bytes()
            fat+=bytes(-len(fat)%4096)
            struct.pack_into("<HBBBBHQQ",fat,8+24*i,machine,image[7],image[8],2,1,0,len(fat),len(image))
            fat+=image
        return {"memory.abi":abi.read_bytes(),"memory.rel":bytes(fat)}
