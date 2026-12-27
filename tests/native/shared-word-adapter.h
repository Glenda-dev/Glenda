// Test-only entry to the same movable Word adapter used by musl. The hook in
// movable.h publishes registration only after the service answered Submit.
unsigned glenda_word_submitted(void) {
  return __atomic_load_n(&word_submitted, __ATOMIC_ACQUIRE);
}

long glenda_shared_word(unsigned *addr, unsigned op, unsigned arg, unsigned move,
                        unsigned *other, unsigned cmp) {
  char request[36] = {0};
  U extra = move;
  memcpy(request, &addr, 8);
  memcpy(request + 8, &op, 4);
  memcpy(request + 12, &arg, 4);
  memcpy(request + 16, &extra, 8);
  memcpy(request + 24, &other, 8);
  memcpy(request + 32, &cmp, 4);
  if (!op)
    __atomic_store_n(&word_probe, (U)addr, __ATOMIC_RELEASE);
  return movable_wait(7, request, sizeof request);
}
