// Linux LP64 syscall ABI. The common probe uses asm-generic identifiers.
// AMD64 has its own numbers and reverses TLS/child_tid at clone.
extern long spawn(long,long,long,long,long);
#if defined(__x86_64__)
#if defined(KEEPER_HTTP)
__attribute__((always_inline))
#endif
static inline long sys(long id,long a,long b,long c,long d,long e,long f) {
    long n;
    switch(id) {
#ifdef BLOCKED
    case 23: n=32;break;
    case 38: n=264;break;
    case 67: n=17;break;
#endif
    case 56: n=257;break;
    case 57: n=3;break;
    case 62: n=8;break;
    case 63: n=0;break;
    case 64: n=1;break;
    case 93: n=60;break;
    case 101: n=35;break;
    case 129: n=62;break;
    case 221: n=59;break;
    case 98: n=202;break;
    case 124: n=24;break;
    case 158: n=158;break;
    case 172: n=39;break;
    case 178: n=186;break;
    case 198: n=41;break;
    case 200: n=49;break;
    case 201: n=50;break;
    case 202: n=43;break;
    case 203: n=42;break;
    case 206: n=44;break;
    case 207: n=45;break;
    case 220: n=56;break;
    case 222: n=9;break;
    case 260: n=61;break;
    default: __builtin_trap();
    }
    register long r10 asm("r10")=d,r8 asm("r8")=e,r9 asm("r9")=f;
    asm volatile("syscall":"+a"(n):"D"(a),"S"(b),"d"(c),"r"(r10),"r"(r8),"r"(r9):"memory","rcx","r11","cc");
    return n;
}
static unsigned *tls(void) {
    unsigned *p;
    asm volatile("mov %%fs:8,%0":"=r"(p)::"memory");
    return p;
}
static long set_tls(void){
    *(unsigned long*)(BASE+0x10008)=BASE+0x10000;
    *(unsigned long*)(BASE+0x20008)=BASE+0x20000;
    return sys(158,0x1002,BASE+0x20000,0,0,0,0);
}
asm(".text\n.global spawn\nspawn:\nmov %r8,%r10\nmov %rcx,%r8\nmov $56,%eax\nsyscall\ntest %rax,%rax\njnz 1f\ncall child\n1: ret\n");
#elif defined(__aarch64__)
static inline long sys(long nr,long a,long b,long c,long d,long e,long f){
    register long x0 asm("x0")=a,x1 asm("x1")=b,x2 asm("x2")=c,x3 asm("x3")=d,x4 asm("x4")=e,x5 asm("x5")=f,x8 asm("x8")=nr;
    asm volatile("svc 0":"+r"(x0):"r"(x8),"r"(x1),"r"(x2),"r"(x3),"r"(x4),"r"(x5):"memory","cc");
    return x0;
}
static unsigned *tls(void){
    unsigned *p;
    asm volatile("mrs %0,tpidr_el0":"=r"(p));
    return p;
}
static long set_tls(void){
    asm volatile("msr tpidr_el0,%0"::"r"(BASE+0x20000):"memory");
    return 0;
}
asm(".text\n.global spawn\nspawn:\nmov x8,#220\nsvc #0\ncbz x0,child\nret\n");
#else
#if defined(__loongarch__)
#define TRAP "syscall 0"
#define GET_TP "move %0,$tp"
#define SET_TP "move $tp,%0"
asm(".text\n.global spawn\nspawn:\nli.w $a7,220\nmove $t0,$a3\nmove $a3,$a4\nmove $a4,$t0\nsyscall 0\nbeqz $a0,child\njr $ra\n");
#elif defined(__riscv)
#define TRAP "ecall"
#define GET_TP "mv %0,tp"
#define SET_TP "mv tp,%0"
asm(".text\n.global spawn\nspawn:\nli a7,220\necall\nbeqz a0,child\nret\n");
#else
#error Unknown Linux ISA
#endif
static inline long sys(long nr,long a,long b,long c,long d,long e,long f){
    register long a0 asm("a0")=a,a1 asm("a1")=b,a2 asm("a2")=c,a3 asm("a3")=d,a4 asm("a4")=e,a5 asm("a5")=f,a7 asm("a7")=nr;
    asm volatile(TRAP:"+r"(a0):"r"(a7),"r"(a1),"r"(a2),"r"(a3),"r"(a4),"r"(a5):"memory");
    return a0;
}
static unsigned *tls(void){
    unsigned *p;
    asm volatile(GET_TP:"=r"(p));
    return p;
}
static long set_tls(void){
    asm volatile(SET_TP::"r"(BASE+0x20000):"memory");
    return 0;
}
#endif
