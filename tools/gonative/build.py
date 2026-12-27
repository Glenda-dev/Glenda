#!/usr/bin/env python3
"""Compile a native Glenda Go program with an isolated overlay.

The compiler's linux selection supplies object and register layouts only. Replace
the process entry, all low level assembly, syscall fallback, clock, entropy and
memory providers. Nothing in GOROOT is changed. --smp selects the static go-smp-v1 profile.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
PORT = ROOT / "runtime/gonative"
ARCH = {"x86_64":"amd64", "aarch64":"arm64", "riscv64":"riscv64", "loongarch64":"loong64"}


def target_env(arch):
    return dict(os.environ, GOOS="linux", GOARCH=arch, CGO_ENABLED="0",
                GOTOOLCHAIN="local", GOWORK="off")


def sub(text, expression, replacement, count=1):
    text, n = re.subn(expression, replacement, text, flags=re.M)
    if n != count:
        raise ValueError(f"unsupported Go source, expected {count} match(es) for {expression}, saw {n}")
    return text


def body(src, name, code):
    return sub(src, r'^(func '+name+r'\(.*?\).*?) \{\n(?s:.*?)^\}', r'\1 {'+code+'}')


def implement(src, entries):
    for name, code in entries.items():
        pat=r'^(?:(?://go:noescape|//go:wasmimport [^\n]+)\n)?(func '+name+r'\([^\n{}]*)$'
        src=sub(src,pat,r'//go:nosplit\n\1 {'+code+'}')
    return src


def registered_park(rt, proc, put):
    # An unmatched user of m.park could confuse the registered state
    # with a wake token. Fail on any change to the audited call sites.
    sites = {
        "proc.go": {"gp.m": 1, "mp": 3, "nmp": 1},
        "rwmutex.go": {"m": 2, "w": 1, "reader": 1},
    }
    for path in rt.glob("*.go"):
        if path.name.endswith("_test.go") or path.name in sites:
            continue
        # scavenger.park() is a method, not a note access.
        if re.search(r"\.\s*park\b(?!\s*\()", path.read_text()):
            raise ValueError(f"unsupported m.park user in {path.name}")
    for name, calls in sites.items():
        src = proc if name == "proc.go" else (rt/name).read_text()
        for obj, count in calls.items():
            field = re.escape(f"&{obj}.park")
            if obj in ("gp.m", "m"):
                src = sub(src, rf"^(\s*)notesleep\(({field})\)\n\1noteclear\(\2\)$",
                          r"\1glendaParkSleep(\2)\n\1noteclear(\2)", count)
            else:
                src = sub(src, rf"^(\s*)notewakeup\(({field})\)$",
                          r"\1glendaParkWake(\2)", count)
        expected = sum(calls.values()) + (1 if name == "proc.go" else 2)
        if len(re.findall(r"\.\s*park\b", src)) != expected:
            raise ValueError(f"unsupported m.park access in {name}")
        put(name, src)
    put("glenda_park.go", (PORT/"smp_park.go.in").read_text())


def overlay(go, out, arch, smp=False, park="standard"):
    if park not in ("standard", "registered") or (park != "standard" and not smp):
        raise ValueError("registered park requires --smp")
    goroot = subprocess.check_output([go, "env", "GOROOT"], text=True, cwd=ROOT, env=target_env(arch))
    src = Path(os.path.abspath(goroot.strip())) / "src"
    rt = src / "runtime"
    edits={}
    def put(name, text):
        # Go cleans ../ in overlay keys but keeps symlinked GOROOT paths.
        path = Path(os.path.abspath(rt/name))
        target=out/path.relative_to(src)
        target.parent.mkdir(parents=True,exist_ok=True)
        target.write_text(text)
        edits[str(path)]=str(target)
    def read(name):
        return (rt/name).read_text()
    def include(name):
        return sub(read(name),r'^//go:build .*','')
    machine = {"amd64": 62, "arm64": 183, "riscv64": 243, "loong64": 258}[arch]
    launch=sub((PORT/"launch/record.go").read_text(),r"^package launch$", "package runtime")
    port=(PORT/"port.go.in").read_text()
    entry=(PORT/f"{arch}.s.in").read_text()
    if smp:
        put("glenda_cpu.go",sub((PORT/"launch/cpu.go").read_text(),r"^package launch$", "package runtime"))
        launch=sub(launch,r'^(\s*vec\[n\+1\+i\] = .*)$',r"""
        if key == "GLENDA_NCPU" {
            glendaNCPU=gnaCPUCount(value)
            if glendaNCPU==0 {return 0,0,false}
        }
\1""")
        launch=sub(launch,r'^\s*if key == "rt.platform" \{',r"""
        if !glendaSession(key,protocol,h) { return 0,0,false }
        if key == "rt.platform" {""")
        port=sub(port,r"^// One Glenda.*\n// scheduler.*","// Static go-smp-v1.")
        port=sub(port,r"Only one M can submit or acknowledge here.", "Each M owns a separate IPC window.")
        port=sub(port,"single-carrier program","native process")
        port=sub(port,r"glendaLoad\(glendaArgs\[3\], 272\)", "glendaLoad(glendaRX(), 272)", 2)
        port=sub(port,r"exit\(203\)", "glendaAbort(glendaRX(),203)")
        port=body(port,"glendaExit","glendaGroupExit(code)")
        port=body(port,"GlendaCall","return glendaPlatformCall(method,a,b,c,d)")
        put("glenda_smp.go",(PORT/"smp.go.in").read_text())
        entry+='\n#include "go_asm.h"\n'+(PORT/f"smp_{arch}.s.in").read_text()
        put("runtime2.go",sub(read("runtime2.go"),r"^(\s*tls +\[tlsSlots\]uintptr.*)$",
            r"\1\n\tglendaTP, glendaBinding, glendaID uintptr\n\tglendaChecked uint64"))
    put("glenda_launch.go",launch)
    put("glenda.go",port + f"\nconst glendaMachine = {machine}\n")
    put(f"rt0_linux_{arch}.s",entry)
    put(f"sys_linux_{arch}.s","// Native entry and Invoke are in rt0.\n")
    put("mem_nonsbrk.go","package runtime\n")
    put("set_vma_name_linux.go",read("set_vma_name_linux.go")+"\nconst _EINVAL=22\n")
    put("mem_linux.go",body(include("mem_sbrk.go"),"initBloc",
        "bloc=glendaLoad(glendaArgs[0],32); blocMax=bloc+glendaLoad(glendaArgs[0],40)"))
    malloc=read("malloc.go")
    for name,bits in (("heapAddrBits",36),("logHeapArenaBytes",22),("arenaBaseOffset",0)):
        malloc=sub(malloc,r'^\s*'+name+' = .+', '\n\t'+name+' = '+str(bits))
    put("malloc.go",malloc)
    # SMP keeps sysmon, M parking and GC coordination. Only the proof
    # that a detached M has stopped using its stack differs from Linux.
    if not smp:
        proc=read("proc.go")
        proc=sub(proc,'^const haveSysmon = GOARCH != "wasm"', 'const haveSysmon = false')
        proc=sub(proc,r'if GOARCH == "wasm" \{( // no threads[^\n]*|\n\s*return // no threads[^\n]*)',r'if !haveSysmon {\1',4)
    else:
        put("glenda_reap.go",(PORT/"smp_reap.go.in").read_text())
        proc=sub(read("proc.go"),r'^(\tif sched.freem != nil \{)\n\t\tlock\(&sched.lock\)',
                 r'\1\n\t\tfinished := glendaFinished()\n\t\tlock(&sched.lock)')
        proc=sub(proc,r'^(\t+wait := freem.freeWait.Load\(\))$',r"""\1
            if wait == freeMWait && finished.confirmed(freem.glendaID) &&
                freem.freeWait.CompareAndSwap(freeMWait,freeMStack) {
                wait=freeMStack
            }""")
    if park == "registered":
        registered_park(rt, proc, put)
    else:
        put("proc.go",proc)
    put("fds_unix.go",include("fds_nonunix.go"))
    put("netpoll_epoll.go", (PORT/("smp_timers.go.in" if smp else "timers.go.in")).read_text())
    put("stubs2.go", implement(read("stubs2.go"),{
        "read":"return -9","closefd":"return -9","exit":"glendaExit(code)",
        "usleep":"glendaSleep(usec)" if smp else "until:=glendaNow()+int64(usec)*1000; for glendaNow()<until {}",
        "write1":"return glendaWrite(p,n)","open":"return -2","madvise":"return -38",
        "exitThread":"glendaRetire()" if smp else "exit(210)"}))
    put("stubs3.go",implement(read("stubs3.go"),{"nanotime1":"return glendaNow()"}))
    put("stubs_linux.go",implement(read("stubs_linux.go"),{
        "sbrk0":"return bloc","access":"return -2","socket":"return -38","connect":"return -38"}))
    put("os_linux64.go",implement(read("os_linux64.go"),{"futex":"return glendaFutex(addr,op,val,ts)" if smp else "return -38","timer_settime":"return -38"}))
    plat=read("os_linux.go")
    if smp:
        plat=body(plat,"newosproc","glendaNew(mp)")
    for name,code in {
        "sysargs":"glendaCheck();glendaInitial();physPageSize=4096" if smp else "glendaCheck();physPageSize=4096",
        "osinit":"numCPUStartup=glendaNCPU;physPageSize=4096;initBloc()" if smp else "numCPUStartup=1;physPageSize=4096;initBloc()",
        "goenvs":"goenvs_unix()", "getCPUCount":"return glendaNCPU" if smp else "return 1", "readRandom":"return GlendaRandom(r)",
        "minit":"" if smp else "getg().m.procid=1", "mpreinit":"", "unminit":"",
    }.items():
        plat=body(plat,name,code)
    plat=sub(plat,r'^\s*"internal/goarch"','')
    put("os_linux.go",implement(plat,{
        "mincore":"return -38","gettid":"return uint32(getg().m.procid)" if smp else "return 1","sigaltstack":"", "setitimer":"",
        "timer_create":"return -38","timer_delete":"return -38", "rtsigprocmask":"",
        "raise":"exit(int32(sig)+128)","raiseproc":"exit(int32(sig)+128)",
        "sched_getaffinity":"return -38","osyield":"","pipe2":"return -1,-1,38",
        "rt_sigaction":"return -38","getpid":"return 1","tgkill":"exit(211)"}))
    signals=body(read("signal_unix.go"),"initsig","")
    if smp:
        # No signal-based preemption. Preserve Go's cooperative safe points.
        signals=sub(signals,"const preemptMSupported = true","const preemptMSupported = false")
    put("signal_unix.go",signals)
    put("cgo_sigaction.go",implement(read("cgo_sigaction.go"),{"callCgoSigaction":"return -38"}))
    if arch=="amd64":
        put("time_linux_amd64.s","// Native clock provided by Invoke.\n")
        put("timeasm.go",implement(read("timeasm.go"),{
            "time_now":"sec,nsec=glendaWall();mono=glendaNow();return"}))
    else:
        put("timestub2.go",implement(read("timestub2.go"),{"walltime":"return glendaWall()"}))
    u="../internal/runtime/syscall/linux/"
    put(u+"syscall_linux.go",implement(read(u+"syscall_linux.go"),{
        "Syscall6":"return ^uintptr(0),0,38"}))
    put(u+f"asm_linux_{arch}.s","// No syscall table in native execution.\n")
    put("../crypto/internal/sysrand/rand_getrandom.go",'''package sysrand
import "runtime"
func read(b []byte) error {runtime.GlendaRandom(b); return nil}
''')
    path=out/"overlay.json"
    path.write_text(json.dumps({"Replace":edits},indent=2))
    return path


def build(isa, pkg, output, go="go", smp=False, park="standard"):
    arch=ARCH[isa]
    env=target_env(arch)
    output=output.resolve()
    output.parent.mkdir(exist_ok=True,parents=True)
    with tempfile.TemporaryDirectory(prefix="glenda-go-") as work:
        args=[go,"build","-trimpath","-buildvcs=false","-mod=readonly","-tags=glenda,netgo,osusergo"+(",glendasmp" if smp else ""),
              "-overlay",str(overlay(go,Path(work),arch,smp,park)),"-ldflags","-w -buildid= -T 0x401000",
              "-o",str(output),pkg]
        subprocess.run(args,cwd=ROOT,env=env,check=True)


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("isa",choices=ARCH)
    parser.add_argument("package")
    parser.add_argument("output",type=Path)
    parser.add_argument("--smp", action="store_true", help="static go-smp-v1 with GLENDA_NCPU")
    parser.add_argument("--park", choices=("standard", "registered"), default="standard",
                        help="m.park wake strategy (registered requires --smp)")
    a=parser.parse_args()
    if not a.smp and a.park != "standard":
        parser.error("registered park requires --smp")
    build(a.isa,a.package,a.output,smp=a.smp,park=a.park)
