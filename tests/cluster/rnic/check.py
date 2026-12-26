"""Exercise NIC work requests only, independently of the Glenda Portal."""
import contextlib
import errno
import json
import mmap
from pathlib import Path
import secrets
import struct
import sys
import time

from fabric import Fabric


class Lane:
    def __init__(self, regions, owner, peer, lane):
        self.m = regions[owner]
        i = (peer-1)*2+lane
        self.cmd = 0x1000+i*4096
        self.tx = 0x20000+i*0x50000
        self.rx = self.tx+65536
        self.bulk = self.tx+131072
        self.name = f"{owner}->{peer}/{lane}"
        self.seq = self.word(1)

    def word(self, i):
        return struct.unpack_from("<Q", self.m, self.cmd+8*i)[0]

    def post(self, op, length=0, off=0, remote=0, key=0, binding=None):
        if self.seq != self.word(1):
            raise RuntimeError("unfinished request")
        struct.pack_into("<5Q", self.m, self.cmd+24, op, length, off, remote, key)
        if binding is not None:
            struct.pack_into("<32s", self.m, self.cmd+96, binding)
        self.seq += 1
        # This independent harness runs on x86-64 with aligned u64 accesses.
        struct.pack_into("<Q", self.m, self.cmd, self.seq)
        return self

    def wait(self, allowed=(0,)):
        end = time.monotonic()+25
        while self.word(1)!=self.seq:
            if time.monotonic()>end:
                raise TimeoutError((self.name,self.word(3)))
            time.sleep(.0005)
        status = struct.unpack_from("<q",self.m,self.cmd+16)[0]
        if status not in allowed:
            raise ValueError((self.name,self.word(3),status))
        return status

    def poll(self, op):
        end = time.monotonic()+10
        while self.post(op).wait((0,-errno.EAGAIN)):
            if time.monotonic()>end:
                raise TimeoutError((self.name,op))

    def counts(self):
        return [self.word(i) for i in range(16,20)]


def connect(regions, low, high, lane):
    a,b = Lane(regions,low,high,lane),Lane(regions,high,low,lane)
    # Synthetic private data tests the transport primitive, never a claim
    # of TLS authentication. The real Glenda Portal provides its exporter.
    token = secrets.token_bytes(32)
    b.post(1,binding=token)
    a.post(1,binding=token).wait()
    b.wait()
    assert a.word(8)==b.word(9)!=0 and b.word(8)==a.word(9)!=0
    for q in (a,b):
        q.post(5,8).wait((-errno.EACCES,))
        q.post(2).wait()
    return a,b


def frame(a,b):
    data = bytes((i*13+7)%256 for i in range(65536))
    a.m[a.tx:a.tx+len(data)] = data
    a.post(12,len(data)).wait()
    b.poll(4)
    a.poll(13)
    assert b.word(4)==len(data) and b.m[b.rx:b.rx+len(data)]==data
    b.post(11).wait()


def move(a,b,write):
    n = 65539
    off = 123
    data = secrets.token_bytes(n)
    source,dest = (a,b) if write else (b,a)
    source.m[source.bulk+off:source.bulk+off+n]=data
    dest.m[dest.bulk:dest.bulk+off+n+1]=b"#"*(off+n+1)
    b.post(5 if write else 6,n,off).wait()
    a.post(8 if write else 9,n,off,b.word(10),b.word(11)).wait()
    b.post(7).wait()
    assert dest.m[dest.bulk+off-1:dest.bulk+off+n+1]==b"#"+data+b"#"


def regions(stack,info):
    windows={}
    for n,w in info.items():
        with open(w["path"],"r+b") as fd:
            windows[int(n)]=stack.enter_context(mmap.mmap(fd.fileno(),w["size"],offset=w["offset"]))
    return windows


def check(f):
    with contextlib.ExitStack() as stack:
        windows=regions(stack,f.regions)
        report={"before":{n:f.stats(n) for n in f.vms}}
        lanes={}
        for i,j in [(1,2),(1,3),(2,3)]:
            for lane in (0,1):
                try:
                    a,b=connect(windows,i,j,lane)
                except Exception:
                    print(report["before"],{n:f.stats(n) for n in f.vms})
                    raise
                lanes[i,j,lane]=a,b
                for x,y in ((a,b),(b,a)):
                    frame(x,y)
                    move(x,y,True)
                    move(x,y,False)
                print("passed",a.name,b.name,flush=True)
        report["after"]={n:f.stats(n) for n in f.vms}
        for n in f.vms:
            for name in ["tx_packets","rx_packets","tx_bytes","rx_bytes"]:
                assert report["after"][n][name]>report["before"][n][name]
        report["counts"]={q.name:q.counts() for pair in lanes.values() for q in pair}
        assert all(c==[1,1,1,1] for c in report["counts"].values())
        f.link(1,False)
        a,b=lanes[1,2,1]
        result=b.post(3,64).wait((-errno.EIO,-errno.ETIMEDOUT,-errno.ECONNRESET))
        report["interrupted_send"]=result
        f.stop(1)
        a,b=lanes[2,3,1]
        frame(a,b)
        frame(b,a)
        report["after_stop"]={q.name:q.counts() for q in (a,b)}
        for q in (a,b):
            q.post(10).wait()
        (f.output/"report.json").write_text(json.dumps(report,indent=2)+"\n")


if __name__=="__main__":
    with Fabric(sys.argv[1]) as fabric:
        check(fabric)
    print("RC PASS")
