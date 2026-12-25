// The signed probe exposes one leaf entry. Runtime calls pass through the
// current carrier's kernel gateway, with no imported kernel symbol or address.
typedef unsigned long Word;
struct Carrier {
    Word (*gate)(struct Carrier *, Word, Word, Word, Word);
    Word *parameter;
    Word channel;
    Word *parent;
    Word output;
    Word *shadow;
    Word *suspended;
};
static struct Carrier *current;
extern Word receive(Word *) __asm__("glenda/tools/llgo/testdata.Receive");
extern int resume(void *, void *, void *) __asm__("glenda/tools/llgo/testdata.Receive$resume");
extern void register_roots(void) __asm__("glenda/tools/llgo/testdata.$registerGCRoots");
extern void *input __asm__("glenda/tools/llgo/testdata.input");
extern const unsigned char *const glenda_receive_bitmap;

static Word call(Word op, Word a, Word b, Word c) {
    return current->gate(current, op, a, b, c);
}
void roots(Word *node) __asm__("runtime.gcRegisterRootTable");
void roots(Word *node) {
    Word *entry = (Word *)node[1];
    if (node[2] == 1 && entry[0] == (Word)&input && entry[1] == 8)
        call(1, (Word)input, 0, 0);
}
void *tls(void) __asm__("runtime.tlsPtr");
void *tls(void) { return &current->shadow; }
void push2(void *, void *) __asm__("runtime.gcPush2");
void push2(void *t, void *s) { call(2, (Word)t, (Word)s, 2); }
void push3(void *, void *) __asm__("runtime.gcPush3");
void push3(void *t, void *s) { call(2, (Word)t, (Word)s, 3); }
void pop(void *, void *) __asm__("runtime.gcPop");
void pop(void *t, void *s) { call(3, (Word)t, (Word)s, 0); }
_Bool recv(void *, void *, _Bool) __asm__("runtime.chanrecvGo");
_Bool recv(void *ch, void *out, _Bool block) {
    return call(4, (Word)ch, (Word)out, block);
}
void *alloc(Word) __asm__("runtime.coroAllocFrame");
void *alloc(Word n) { return (void *)call(5, n, 0, 0); }
void suspend(int, void *) __asm__("runtime.coroSuspend");
void suspend(int state, void *frame) { call(6, state, (Word)frame, 0); }
void release(void *) __asm__("runtime.coroFreeFrame");
void release(void *frame) { call(7, (Word)frame, 0, 0); }
void nil(void *) __asm__("runtime.checkNil");
void nil(void *p) { (void)p; __builtin_trap(); }
void _Unwind_Resume(void *p) { (void)p; __builtin_trap(); }
void __llgo_eh_personality(void) { __builtin_trap(); }

Word glenda_entry(Word op, struct Carrier *carrier) {
    if (op == 0 && !current && *glenda_receive_bitmap == 9) {
        current = carrier;
        input = &carrier->channel;
        register_roots();
        return (Word)resume;
    }
    if (op == 4) return current || input ? ~0UL : 0;
    if (!current || !carrier) return ~0UL;
    // Dispatch only the registered continuation on a lent second TLS.
    // Keep the global channel registration and restore the original TLS.
    if (op == 2 && input == &current->channel && !current->shadow && !current->suspended) {
        struct Carrier *owner = current;
        current = carrier;
        Word status = resume(tls(), current->parent, &current->output);
        current = owner;
        return status;
    }
    if (current != carrier) return ~0UL;
    if (op == 1) {
        Word value = receive(current->parameter);
        if (current->suspended) return 1;
        current->output = value;
        return 0;
    }
    if (op == 3 && !current->shadow && !current->suspended) {
        input = 0;
        current = 0;
        return 0;
    }
    return ~0UL;
}
