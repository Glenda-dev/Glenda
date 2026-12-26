// Single fixed-stack carrier. This file is linked locally into each module.
typedef unsigned long word;
typedef void (*panic_fn)(word, word);
extern word glenda_entry(word, word);
#ifdef __loongarch__
static inline const word *start(void) {
    const word *p;
    __asm__("la.local %0, glenda_start" : "=r"(p));
    return p;
}
#define glenda_start start()
#else
extern const word glenda_start[14] __attribute__((visibility("hidden")));
#endif

static inline word *state(void) { return (word *)glenda_start[6]; }
static inline const word *table(void) { return (const word *)glenda_start[4]; }

void bounds(word i, word n) __asm__("runtime.checkBounds");
void bounds(word i, word n) { ((panic_fn)table()[6])(i,n); __builtin_trap(); }
void nil(word p) __asm__("runtime.checkNil");
void nil(word p) { ((panic_fn)table()[7])(p,0); __builtin_trap(); }

word glenda_boot(word self, word space, word tx, word rx) {
    if (!self || !space || !tx || !rx || glenda_start[0]!=0x131534d47UL ||
#ifdef WORKERS
        (glenda_start[1]!=(1UL<<32|112) || glenda_start[10]!=(1UL<<32|6UL<<16|3) ||
         !glenda_start[11] || glenda_start[12]!=2048 || !glenda_start[13]) ||
#else
        glenda_start[1]!=80 ||
#endif
        glenda_start[8]!=((word)ROLE<<32|1) ||
        table()[0]!=0x131544847UL || table()[1]!=0x200000040UL ||
        *(const unsigned *)(rx+256)!=0x31545347) return -1;
    word *s=state();
    if (s[0]) return -1;
    s[0]=1;
    // The private operation record follows the approved TLS slot.
    // TX preceding Control remains untouched.
    s[1]=glenda_start[6]+256;
    s[8]=*(const word *)(rx+256+120);
    return 0;
}
#define HOOK(name, phase) \
word name(word instance,word generation,word operation) { \
    word *s=state(); \
    if (instance!=glenda_start[2] || generation!=glenda_start[3] || !operation) return -1; \
    if (s[phase+1]) return s[phase+1]==operation ? 0 : -1; \
    if (s[0]!=phase) return -1; \
    s[phase+1]=operation; s[0]=phase+1; return 0; \
}
HOOK(prepare,1)
HOOK(activate,2)
HOOK(quiesce,3)
HOOK(drain,4)
HOOK(finish,5)

word work(word op, word arg) {
    word *s=state();
    if(s[0]!=3 || (ROLE==2 && arg!=s[1])) return -1;
    if (ROLE==2 && op==5) {
        // On the memory stack. The kernel gate accepts only the granted
        // local management branch and this exact pending transaction.
        const word *w=(const word *)arg;
        typedef word (*gate)(word,word,word,word,word,word);
        if ((w[0]!=0x105 && w[0]!=0x106) || w[1]!=0x14 || !s[8]) return -1;
        return ((gate)s[8])(w[1],w[0],w[2],w[3],w[4],w[5]);
    }
#ifdef WORKERS
    if (op==2) {
        extern word glenda_workers(word);
        if (arg!=s[1]) return -1;
        return glenda_workers(arg);
    }
#endif
    return glenda_entry(op,arg);
}

#ifdef WORKERS
// Compiler-generated copies of non-pointer plan records on the fixed stack.
void *memset(void *dest,int value,word n){
    volatile unsigned char *d=dest;
    for(word i=0;i<n;i++) d[i]=(unsigned char)value;
    return dest;
}
void *memcpy(void *dest,const void *source,word n){
    volatile unsigned char *d=dest;
    const volatile unsigned char *s=source;
    for(word i=0;i<n;i++) d[i]=s[i];
    return dest;
}
void *memmove(void *dest,const void *source,word n){
    if ((word)dest<=(word)source) return memcpy(dest,source,n);
    volatile unsigned char *d=dest;
    const volatile unsigned char *s=source;
    while(n){--n; d[n]=s[n];}
    return dest;
}
#endif
