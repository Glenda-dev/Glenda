"""Apply the Glenda platform overlay only to an extracted musl 1.2.6 tree."""
from pathlib import Path
import shutil
import os
import sys
from bindings import generate, ROOT

tree = Path(sys.argv[1])
arch,flags=sys.argv[2:4]
overlay = ROOT/"runtime/native/musl"
shutil.copyfile(overlay / "recvfrom.c", tree / "src/network/recvfrom.c")

def replace(file, old, new):
    path=tree/file
    data=path.read_text()
    if data.count(old)!=1:
        raise RuntimeError(f"unexpected upstream {file}: {old}")
    path.write_text(data.replace(old,new))

(tree/"arch"/arch/"syscall_arch.h").write_text("\n".join(generate())+"\n")
for file in ["thread/aarch64/clone.s","thread/aarch64/__unmapself.s","thread/aarch64/syscall_cp.s","signal/aarch64/restore.s","process/aarch64/vfork.s"]:
    (tree/"src"/file.replace("aarch64",arch)).unlink(missing_ok=True)
if arch=="x86_64":
    (tree/"src/thread/x86_64/__set_thread_area.s").write_text(""".text
.global __set_thread_area
.hidden __set_thread_area
__set_thread_area:
    wrfsbase %rdi
    xor %eax,%eax
    ret
""")
(tree/"src/thread/__unmapself.c").write_text("""#include "pthread_impl.h"
_Noreturn void __unmapself(void *base, size_t len) { __g_exit(0,0); }
""")
(tree/"src/process/vfork.c").write_text("""#include <errno.h>
#include <unistd.h>
pid_t vfork(void) { errno=ENOTSUP; return -1; }
""")
replace("src/signal/restore.c","hidden void __restore()\n{\n}", "hidden void __restore() { __builtin_trap(); }")
replace("src/signal/restore.c","hidden void __restore_rt()\n{\n}", "hidden void __restore_rt() { __builtin_trap(); }")
replace("src/internal/syscall.h","#define __syscall_cp(...) __SYSCALL_DISP(__syscall_cp,__VA_ARGS__)", """hidden void __testcancel(void);
#define __syscall_cp(...) (__testcancel(), __syscall(__VA_ARGS__))""")
# sys_open_cp expands directly to an arity-specific cancellation helper.
# Keep the operation constant at that call site too.
syscall=tree/"src/internal/syscall.h"
text=syscall.read_text()
import re
text,n=re.subn(r"^#define __syscall_cp([0-6])(\([^)]*\)) .*",r"#define __syscall_cp\1\2 (__testcancel(),__syscall\1\2)",text,flags=re.M)
assert n==7
syscall.write_text(text)
replace("src/internal/syscall.h","static inline long __alt_socketcall", "static inline __attribute__((always_inline)) long __alt_socketcall")
path=tree/"src/thread/pthread_cancel.c"
data=path.read_text()
path.write_text(data[:data.index("long __syscall_cp_asm(")] +
                data[data.index("void __testcancel()"):data.index("static void init_cancellation()")] + """
#include "lock.h"
int pthread_cancel(pthread_t t)
{
    extern int __g_manage(pthread_t,unsigned);
    LOCK(t->killlock);
    int rc=ESRCH;
    if (t->tid) {
        int old=a_swap(&t->cancel,1);
        rc=__g_manage(t,8);
        if (rc) a_store(&t->cancel,old);
    }
    UNLOCK(t->killlock);
    return rc;
}
""")
path=tree/"src/thread/pthread_detach.c"
data=path.read_text()
path.write_text(data[:data.index("/* If the cas fails")] + """if (a_cas(&t->g_claim,0,1)) return EINVAL;
    if (t->detach_state==DT_DETACHED) return EINVAL;
    extern int __g_detach(pthread_t);
    int rc=__g_detach(t);
    if (rc) a_store(&t->g_claim,0);
    return rc;
""" + data[data.index("\n}"):])
replace("src/env/__init_tls.c","td->tid = __syscall(SYS_set_tid_address, &__thread_list_lock);","extern int __g_initial_thread(pthread_t);\n\tif (__g_initial_thread(td)<0) return -1;")
# The static CRT cannot issue a normal mmap request before installing TP.
tls=tree/"src/env/__init_tls.c"
text=tls.read_text()
i=text.index("#ifndef SYS_mmap2",text.index("if (libc.tls_size > sizeof builtin_tls)"))
j=text.index("} else {",i)
tls.write_text(text[:i]+"""        extern void *__g_initial_tls(size_t);
        mem = __g_initial_tls(libc.tls_size);
    """+text[j:])
(tree/"crt/glenda.c").write_text('#define GLENDA_STATIC 1\n#include "../ldso/dlstart.c"\n')
replace("src/process/_Fork.c","self->tid = __syscall(SYS_set_tid_address, &__thread_list_lock);","extern void __g_fork_child(void); __g_fork_child(); self->tid = __syscall(SYS_gettid); self->g_tid=self->tid; self->g_port=0;")
replace("src/process/_Fork.c","ret = __syscall(SYS_clone, SIGCHLD, 0);","unsigned mode=0; ret = __g_rpc(\"unix.process\",2,&mode,4);")
replace("src/internal/pthread_impl.h","int tid;", "int tid;\n\tconst unsigned long *g_binding;\n\tunsigned long g_port, g_tid;\n\tvolatile int g_claim;")
replace("src/thread/pthread_create.c","ret = __clone((c11 ? start_c11 : start), stack, flags, args, &new->tid, TP_ADJ(new), &__thread_list_lock);","""extern int __g_start(int (*)(void *),void *,void *,size_t,pthread_t);
    ret = __g_start(c11 ? start_c11 : start,args,stack_limit,(size_t)(stack-stack_limit),new);""")
replace("src/thread/pthread_create.c","__syscall(SYS_set_tid_address, &args->control);","a_store(&args->control,0); __wake(&args->control,1,1);")
replace("ldso/dynlink.c",'env_path = getenv("LD_LIBRARY_PATH");','env_path = 0;')
replace("ldso/dynlink.c",'env_preload = getenv("LD_PRELOAD");','env_preload = 0;')
for source, dest in [("platform.c","src/env/glenda.c"),("movable.h","src/env/movable.h"),("levels.h","src/env/levels.h"),("complex.c","src/complex/glenda.c"),("bootstrap.c","ldso/dlstart.c")]:
    shutil.copyfile(overlay/source,tree/dest)
(tree/"config.mak").write_text(f"""ARCH={arch}
CC=clang {flags}
AR=llvm-ar
RANLIB=llvm-ranlib
CFLAGS=-fno-stack-protector -fno-builtin -ffunction-sections -fdata-sections -Wno-unused-command-line-argument -Wno-shift-op-parentheses
LIBCC=
prefix=/usr
includedir=/usr/include
""")
# Clang's unknown-OS driver uses the host GCC for final links. Invoke LLD
# directly, including the target-only long-double complex intrinsics.
make=tree/"Makefile"
data=make.read_text().replace("AOBJS = $(LIBC_OBJS)", "AOBJS = $(LOBJS)")
# Static and shared libraries use the same audited objects, excluding ldso.
data += "\nobj/crt/glenda.o: ldso/dlstart.c\nobj/crt/glenda.o: CFLAGS_ALL += -fPIE\n"
start=data.index("lib/libc.so: $(LOBJS)")
end=data.index("lib/libc.a:",start)
make.write_text(data[:start]+"""lib/libc.so: $(LOBJS) $(LDSO_OBJS)
	ld.lld -shared -Bsymbolic-functions --gc-sections --no-undefined -z now -z relro -soname libc.so -e _dlstart -o $@ $(LOBJS) $(LDSO_OBJS) ../invoke.o ../safepoint.o ../libbridge.a --exclude-libs libbridge.a

"""+data[end:])
replace("src/thread/pthread_create.c","struct start_args {","struct start_args {\n\tuintptr_t g_tp;")
replace("src/thread/pthread_create.c","args->start_func = entry;","args->g_tp = (uintptr_t)TP_ADJ(new);\n\targs->start_func = entry;")
replace("src/thread/pthread_create.c","self->prev = self->next = self;","self->prev = self->next = self;\n\t__tl_unlock();")
# Allow only installed objects or service-staged memory. Do not use paths,
# environment overrides or ordinary Unix files to acquire executable pages.
dyn="ldso/dynlink.c"
replace(dyn,"static struct dso *load_library(const char *name, struct dso *needed_by)", """static void kernel_mapped_dso(struct dso *);
hidden long __g_stage(const char *, size_t *);
hidden int __g_finish(int);
static struct dso *load_library(const char *name, struct dso *needed_by)""")
# Nginx resolves load_module to an absolute name before calling dlopen.
# Canonicalize the one deployment namespace before self/NOLOAD lookup.
# Only the basename can reach Images.stage, even via an absolute alias.
replace(dyn, "/* Catch and block attempts to reload the implementation itself */", """
    if (strchr(name, '/') && strcmp(name, ldso.name)) {
        if (strncmp(name, "/lib/", 5) || !name[5] || strchr(name+5, '/') ||
            !strcmp(name+5, ".") || !strcmp(name+5, "..")) {
            errno = ENOENT;
            return 0;
        }
        name += 5;
    }
    /* Catch and block attempts to reload the implementation itself */""")
source=(tree/dyn).read_text()
i=source.index("if (strchr(name, '/')) {",source.index("static struct dso *load_library"))
j=source.index("/* Avoid the danger",i)
source=source[:i]+"""for (p=head->next; p; p=p->next)
        if (!strcmp(p->name, name)) return p;
    if (noload) return 0;
    size_t object[8] = {0};
    if (__g_stage(name, object)<0 || !object[0] || !object[1] || !object[2] ||
        !(unsigned)object[3] || (object[3]>>33)) {
        errno = ENOENT;
        return 0;
    }
    for (p=head->next; p; p=p->next)
        if (p->ino==object[0]) return p;
    st.st_dev = 0;
    st.st_ino = object[0];
    pathname = name;
    temp_dso.base = (void *)object[1];
    temp_dso.phdr = (void *)object[2];
    temp_dso.phnum = (unsigned)object[3];
    temp_dso.phentsize = sizeof(Phdr);
    kernel_mapped_dso(&temp_dso);
    for (size_t i=0; i<temp_dso.phnum; i++) {
        Phdr *ph = &temp_dso.phdr[i];
        if (ph->p_type==PT_TLS) {
            if (temp_dso.tls.image || ph->p_filesz > ph->p_memsz ||
                ph->p_memsz > PTRDIFF_MAX / 4 || ph->p_align > PTRDIFF_MAX / 4 ||
                (ph->p_align & (ph->p_align-1))) {
                errno = ENOEXEC;
                return 0;
            }
            temp_dso.tls.image = laddr(&temp_dso,ph->p_vaddr);
            temp_dso.tls.len = ph->p_filesz;
            temp_dso.tls.size = ph->p_memsz;
            temp_dso.tls.align = ph->p_align ? ph->p_align : 1;
        }
    }
    """+source[j:]
(tree/dyn).write_text(source)
replace(dyn,"static void unmap_library(struct dso *dso)\n{","static void unmap_library(struct dso *dso)\n{\n\tif (dso->kernel_mapped) return;")
replace(dyn,"if (!file) return head;","if (!file) return head;\n\tmode = (mode & ~RTLD_LAZY) | RTLD_NOW;")
replace(dyn,"if (ldso_fail) _exit(127);","if (ldso_fail || __g_finish(1)<0) _exit(127);")
replace(dyn,"\tredo_lazy_relocs();","\tif (__g_finish(1)<0) longjmp(*rtld_fail, 1);\n\tredo_lazy_relocs();")
replace(dyn,"end:\n\tdebug.state = RT_CONSISTENT;", "end:\n\tif (!p && __g_finish(0)<0) a_crash();\n\tdebug.state = RT_CONSISTENT;")
if arch=="riscv64":
    # Executable publication belongs to Images. There is no Linux vDSO.
    replace("src/linux/cache.c","void *p = __vdsosym(VDSO_FLUSH_ICACHE_VER, VDSO_FLUSH_ICACHE_SYM);","void *p = 0;")
replace("src/thread/pthread_join.c","\t__pthread_testcancel();","\tif (t==__pthread_self()) return EDEADLK;\n\t__pthread_testcancel();")
replace("src/thread/pthread_join.c","\t__tl_sync(t);","""    extern int __g_wait_exited(pthread_t);
    r = __g_wait_exited(t);
    if (r) return r;
    __tl_sync(t);""")
# Do not advertise unsupported scheduling and cancellation semantics.
replace("src/thread/pthread_kill.c","__syscall(SYS_tkill, t->tid, sig)","__syscall(SYS_tgkill, __syscall(SYS_getpid), t->tid, sig)")
replace("src/thread/pthread_setcanceltype.c", "if (old)", "if (new==PTHREAD_CANCEL_ASYNCHRONOUS) return ENOTSUP;\n\tif (old)")
for file,begin,end,check in [
    ("protocol","case PTHREAD_PRIO_INHERIT:", "case PTHREAD_PRIO_PROTECT:", "case PTHREAD_PRIO_INHERIT: "),
    ("robust","if (robust) {","a->__attr &= ~4;", "if (robust) return ENOTSUP;\n\t"),
]:
    path=tree/f"src/thread/pthread_mutexattr_set{file}.c"
    text=path.read_text()
    text=text[:text.index(begin)]+check+text[text.index(end):]
    text=re.sub(r"static volatile int check_.*?;\n", "", text)
    path.write_text(text.replace("\tint r;\n",""))
shutil.copytree(overlay.parent/"include"/"glenda",tree/"include"/"glenda")
shutil.copyfile(overlay/"fork.c",tree/"src/process/glenda_registry.c")
with (tree/"src/internal/pthread_impl.h").open("a") as f:
    f.write("""
hidden int __g_check_fork(int);
hidden void __g_after_fork(int);
hidden int __g_track(void *,int,int);
hidden int __g_release(void *,int);
""")
for op in ("lock","unlock","trylock","timedlock"):
    replace("src/thread/pthread_mutex_"+op+".c",f"weak_alias(__pthread_mutex_{op}, pthread_mutex_{op});","")
for kind,what,var in [(0,"mutex","m"),(1,"cond","c")]:
    replace(f"src/thread/pthread_{what}_init.c","return 0;",f"return __g_track({var},{kind},0);")
    replace(f"src/thread/pthread_{what}_destroy.c","return 0;",f"return __g_release({'mutex' if not kind else 'c'},1);")
replace("src/thread/pthread_cond_timedwait.c","struct waiter node = { 0 };", """int reg=__g_track(c,1,0);
    if (reg) return reg;
    struct waiter node = { 0 };""")
# A condition wait retains the registration across its internal unlock/lock.
replace("src/thread/pthread_cond_timedwait.c","tmp = pthread_mutex_lock(m)", "tmp = __pthread_mutex_lock(m)")
replace("src/process/fork.c","__fork_handler(-1);","""int multi=libc.threads_minus_1;\n    if (multi) __ldso_atfork(-1);
    int check=__g_check_fork(0);
    if (multi) __ldso_atfork(0);
    if (check) { errno=check; return -1; }
    __fork_handler(-1);""")
replace("src/process/_Fork.c","#ifdef SYS_fork", """int check=__g_check_fork(1);
    if (check) ret=-check;
    else {
#ifdef SYS_fork""")
replace("src/process/_Fork.c","__post_Fork(ret);","""    __g_after_fork(!ret);
    }
    __post_Fork(ret);""")
data=(tree/dyn).read_text()
for op in ("lock","unlock"):
    data=data.replace(f"pthread_mutex_{op}(&init_fini_lock)",f"__pthread_mutex_{op}(&init_fini_lock)")
(tree/dyn).write_text(data+"""
// The dynamic loader retains closed objects. Every participating executable
// and DSO must carry its own versioned recovery declaration.
hidden int __g_participants(void) {
    for (struct dso *p=head; p; p=p->next) {
        if (p==&ldso) continue;
        struct symdef decl=find_sym(p,"__glenda_fork_contract_v1",1);
        if (decl.dso!=p || !decl.sym || decl.sym->st_size!=8 ||
            (decl.sym->st_info & 15)!=STT_OBJECT) return 0;
        uint64_t bits;
        memcpy(&bits,laddr(p,decl.sym->st_value),8);
        if (bits!=0x00000001314b4647ULL) return 0;
    }
    return 1;
}
""")
replace("src/thread/__timedwait.c","r = -__futex4_cp(addr, FUTEX_WAIT|priv, val, top);","""pthread_t self=__pthread_self();
    if (self->cancel && self->canceldisable==PTHREAD_CANCEL_MASKED) return ECANCELED;
    r = -__futex4_cp(addr, FUTEX_WAIT|priv, val, top);
    if (r==EINTR && self->cancel) {
        if (self->canceldisable==PTHREAD_CANCEL_MASKED) return ECANCELED;
        __pthread_testcancel();
    }""")
replace("src/thread/pthread_join.c","static int __pthread_timedjoin_np(", "static int join_claimed(")
replace("src/thread/pthread_join.c","if (state >= DT_DETACHED) a_crash();", "if (state >= DT_DETACHED) return EINVAL;")
replace("src/thread/pthread_join.c","int __pthread_join(pthread_t t, void **res)", """static void release_claim(void *p) {
    a_store(&((pthread_t)p)->g_claim,0);
}
static int __pthread_timedjoin_np(pthread_t t, void **res, const struct timespec *at) {
    int rc;
    if (a_cas(&t->g_claim,0,1)) return EINVAL;
    pthread_cleanup_push(release_claim,t);
    rc=join_claimed(t,res,at);
    pthread_cleanup_pop(rc!=0);
    return rc;
}
int __pthread_join(pthread_t t, void **res)""")
replace("src/thread/pthread_create.c","int __pthread_create(pthread_t *restrict res,", "hidden void __g_reap(void);\nint __pthread_create(pthread_t *restrict res,")
replace("src/thread/pthread_create.c","void *restrict arg)\n{","void *restrict arg)\n{\n\t__g_reap();")
replace("src/thread/__unmapself.c","__g_exit(0,0);", "extern void __g_defer(void *,size_t); __g_defer(base,len); __g_exit(0,0);")

replace("src/thread/pthread_create.c","\t\texit(0);","""        extern int __g_last(void);
        if (!__g_last()) __g_exit(0,0);
        exit(0);""")
# Native local carriers cannot interrupt each other's DTV installation while
# the thread list is held. Publish each complete DTV with release ordering.
# musl's fallback broadcasts a private Linux signal and waits for it forever
# on an ABI without tkill, even when the operation is local.
replace(dyn,"__membarrier(MEMBARRIER_CMD_PRIVATE_EXPEDITED, 0);","__atomic_thread_fence(__ATOMIC_SEQ_CST);")
replace(dyn,"td->dtv = newdtv[j];","__atomic_store_n(&td->dtv, newdtv[j], __ATOMIC_RELEASE);")
replace("src/thread/__tls_get_addr.c","self->dtv[v[0]]","__atomic_load_n(&self->dtv,__ATOMIC_ACQUIRE)[v[0]]")
# Keep the allocator and all public mmap functions unchanged. Only mallocng
# can request a data group backed by the movable heap.
backend = os.environ.get("GLENDA_MALLOC_GROUPS", "arena")
if backend not in ("arena", "map"):
    raise ValueError("GLENDA_MALLOC_GROUPS must be arena or map")
if backend == "map":
    replace("src/env/glenda.c", "if (binding[8] == 0x131564d47UL", "if (0 && binding[8] == 0x131564d47UL")
shutil.copyfile(overlay/"arena.h",tree/"src/env/arena.h")
glue = "src/malloc/mallocng/glue.h"
replace(glue,"#define mmap __mmap","""hidden void *__g_group(void *,size_t,int,int,int,off_t);
hidden int __g_group_free(void *,size_t);
hidden void *__g_group_resize(void *,size_t,size_t,int);
hidden void __g_arena_atfork(int);
#define mmap __g_group
#define munmap __g_group_free""")
replace(glue,"#define mremap __mremap","#define mremap __g_group_resize")
replace(glue,"if (who<0) rdlock();\n\telse if (who>0) resetlock();","""if (who<0) {rdlock(); __g_arena_atfork(-1); return;}
    __g_arena_atfork(who);
    if (who>0) resetlock();""")
