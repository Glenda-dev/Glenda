// Only this checked bridge sees the carrier. LLGo handles scalars only.
typedef unsigned long Word;
struct Carrier {
    Word (*enter)(struct Carrier *, Word, Word, Word);
};
static struct Carrier *current;
extern Word glenda_handle(Word);
Word glenda_chain_call(Word method, Word value) {
    return current->enter(current, ROLE, method, value);
}
Word glenda_entry(struct Carrier *carrier, Word value) {
    if (current || !carrier) return 0;
    current = carrier;
    // Only this reviewed frame lends a root and a pointer-shaped scalar.
    volatile Word shadow[2] = {0, 0};
    if (carrier->enter(carrier, ROLE, 2, (Word)shadow) != 1 || !shadow[0]) return 0;
    Word reply = glenda_handle(value);
    if (carrier->enter(carrier, ROLE, 3, (Word)shadow) != 1 || shadow[0] || shadow[1]) return 0;
    current = 0;
    return reply;
}
