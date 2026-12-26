// Ordinary private LLGo carrier. No language runtime, stack switching or
// pointer to a host function is linked into the user image.
typedef unsigned long word;
extern word glenda_entry(word, word);
extern const word glenda_start[34] __attribute__((visibility("hidden")));
static inline const word *start(void) {
#ifdef __loongarch__
    const word *p;
    __asm__("la.local %0, glenda_start" : "=r"(p));
    return p;
#elif defined(__aarch64__) && defined(kernel)
    const word *p;
    __asm__("adrp %0, glenda_start\nadd %0,%0,:lo12:glenda_start" : "=r"(p));
    return p;
#else
    return glenda_start;
#endif
}
void bounds(word i, word n) __asm__("runtime.checkBounds");
void bounds(word i, word n) { (void)i; (void)n; __builtin_trap(); }
void nil(word p) __asm__("runtime.checkNil");
void nil(word p) { (void)p; __builtin_trap(); }

#ifdef kernel
static inline word *state(void) {return (word *)start()[6];}
#define HOOK(name, phase) \
word name(word instance,word generation,word operation) { \
    word *s=state(); \
    if (instance!=start()[2] || generation!=start()[3] || !operation) return 1; \
    if (s[phase+1]) return s[phase+1]==operation ? 0 : 3; \
    if (s[0]!=phase || operation!=phase) return 3; \
    s[phase+1]=operation; s[0]=phase+1; return 0; \
}
HOOK(prepare,1)
HOOK(activate,2)
HOOK(quiesce,3)
HOOK(drain,4)
HOOK(finish,5)
word work(word count, word pointer) {
    if (state()[0]!=3 || count!=32 || pointer!=state()[1]) return 1;
    return glenda_entry(count,pointer);
}
#else
static inline void handoff(word result,word ticket) {
#if defined(__aarch64__)
    register word value __asm__("x0")=result;
    register word reply __asm__("x1")=ticket;
    __asm__ volatile("svc #0" : "+r"(value), "+r"(reply) :: "memory");
#elif defined(__x86_64__)
    __asm__ volatile("syscall" : "+a"(result), "+d"(ticket) :: "rcx","r11","memory");
#elif defined(__riscv)
    register word value __asm__("a0")=result;
    register word reply __asm__("a1")=ticket;
    __asm__ volatile("ecall" : "+r"(value), "+r"(reply) :: "memory");
#elif defined(__loongarch__)
    register word value __asm__("a0")=result;
    register word reply __asm__("a1")=ticket;
    __asm__ volatile("syscall 0" : "+r"(value), "+r"(reply) :: "memory");
#endif
}
#endif
// GMS1 is populated after registration. Recheck the exact role and
// grant geometry before retaining any state on either execution path.
static int bindings(const word *r) {
#ifdef kernel
#ifdef provider
    const word n=1;
#else
    const word n=5;
#endif
    if (!r[6] || (r[6]&63) || r[7]!=256) return 0;
#else
    const word n=6;
    if (r[6] || r[7]) return 0;
#endif
    if (r[1] != ((n<<32) | (80+32*n)) || !r[2] || !r[3] || r[9] ||
        !r[5] || *(const word *)r[5]!=0x1314d4d47UL ||
        ((const word *)r[4])[1]!=48) return 0;
    for (word i=0; i<n; ++i) {
        const word *g=r+10+i*4;
        #ifdef provider
        word port=4; // View is output 1 of partition.
#else
        word port=i+6-n;
#endif
        word kind=port==0 ? 1 : port<3 ? 2 : 3;
        word index=port<2 ? 0 : port==2 ? 1 : port-3;
        word rights=kind==2 ? 1024 : 2048;
        if (g[0]!=((index<<32) | (6UL<<16) | kind) ||
            !g[1] || g[2]!=rights || !g[3]) return 0;
    }
    return 1;
}
word glenda_boot(word self,word space,word tx,word rx) {
    const word *record=start();
    if (!self || !space || !tx || !rx || record[0]!=0x131534d47UL ||
        record[8]!=1 || !record[4] || *(const word *)record[4]!=0x131544847UL ||
        !bindings(record))
        return 1;
#ifdef kernel
    word *s=state();
    if (!s || s[0]) return 1;
    s[0]=1;
    s[1]=record[6]+256;
    return 0;
#else
    if (space!=64 || *(const word *)self!=0x31414e47UL ||
        *(const word *)rx!=0x131525147UL) return 1;
    const word *gna=(const word *)self;
    if (!gna[4] || gna[5]<512) return 1;
    word packet=gna[4]+256;
    const volatile word *control=(const volatile word *)(rx+1024);
    word principal=0, completed=0;
    handoff(0,0);
    for (;;) {
        if (!control[0]) {
            handoff(completed==2 ? glenda_entry(32,packet) : 2,0);
            continue;
        }
        word method=control[8], ticket=control[4], caller=control[7];
        word status=0;
        if (control[0]!=0x131434947UL || control[1]!=0x100a000000601UL ||
            !ticket || !caller || method<1 || method>5 || control[9]!=24)
            status=1;
        else if (principal && principal!=caller)
            status=2;
        else if (control[12]!=record[2] || control[13]!=record[3] ||
                 control[14]!=method || method>completed+1)
            status=3;
        else {
            principal=caller;
            if (method==completed+1) completed=method;
        }
        handoff(status,ticket);
    }
#endif
}

void *memset(void *dst, int c, word n) {
    volatile unsigned char *p=dst;
    while (n--) *p++=(unsigned char)c;
    return dst;
}
void *memcpy(void *dst, const void *src, word n) {
    unsigned char *p=dst;
    const unsigned char *q=src;
    while (n--) *p++=*q++;
    return dst;
}
