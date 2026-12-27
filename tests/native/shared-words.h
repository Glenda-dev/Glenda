// Two distinct shared mappings are present in both the master and worker.
// The private page in between prevents adjacent extents from coalescing.
extern unsigned glenda_word_submitted(void);
extern long glenda_shared_word(unsigned *, unsigned, unsigned, unsigned,
                               unsigned *, unsigned);
static unsigned *word_x, *word_y;
static void shared_setup(void) {
  unsigned *pages[3];
  for (int i = 0; i < 3; ++i) {
    int flags = MAP_ANONYMOUS | (i == 1 ? MAP_PRIVATE : MAP_SHARED);
    pages[i] = mmap(0, 4096, PROT_READ | PROT_WRITE, flags, -1, 0);
    CHECK(pages[i] != MAP_FAILED);
    pages[i][0] = 91 + i;
  }
  int first = (unsigned long)pages[0] < (unsigned long)pages[2] ? 0 : 2;
  word_x = pages[first] + 2;
  word_y = pages[2 - first] + 3;
  *word_x = 42;
  *word_y = 17;
}

static void shared_wait(void) {
  CHECK(*word_x == 42 && *word_y == 17);
  NOTE("C4 shared wait X");
  CHECK(glenda_shared_word(word_x, 0, 42, 0, 0, 0) == 0);
  CHECK(*word_x == 42 && __atomic_load_n(word_y, __ATOMIC_ACQUIRE) == 73);
  __atomic_store_n(word_y + 1, 97, __ATOMIC_RELEASE);
  NOTE("C4 shared wait resumed");
}

static void shared_move(void) {
  while (!glenda_word_submitted())
    sched_yield();
  CHECK(*word_x == 42 && *word_y == 17);
  CHECK(glenda_shared_word(word_x, 4, 0, 1, word_y, 42) == 1);
  CHECK(glenda_shared_word(word_x, 1, 1, 0, 0, 0) == 0);
  __atomic_store_n(word_y, 73, __ATOMIC_RELEASE);
  CHECK(glenda_shared_word(word_y, 1, 1, 0, 0, 0) == 1);
  CHECK(glenda_shared_word(word_y, 1, 1, 0, 0, 0) == 0);
  NOTE("C4 shared requeue=1 wake X=0 Y=1 then 0");
}

static void shared_master(void) {
  CHECK(*word_x == 42 && *word_y == 73 &&
        __atomic_load_n(word_y + 1, __ATOMIC_ACQUIRE) == 97);
  NOTE("C4 shared master 42 73 97");
}
