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
    Word reply = glenda_handle(value);
    current = 0;
    return reply;
}
