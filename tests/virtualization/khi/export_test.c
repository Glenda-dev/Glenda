// Host-side parser negative tests. No guest or transport is emulated here.
#include "export.h"
#include <assert.h>
#include <string.h>
int main(void) {
  struct export_binding p = {.generation = 102};
  struct khr_frame q = {.magic = 0x3152484b,
                        .major = 1,
                        .kind = 1,
                        .generation = 102,
                        .serial = 1,
                        .session = 1,
                        .method = 1,
                        .flags = 1,
                        .values = 20,
                        .input = 5};
  struct khr_frame r;
  q.body[0] = 7;
  q.body[8] = 1;
  q.body[16] = 5;
  memcpy(q.body + 20, "/motd", 5);
  for (unsigned n = 0; n < 89; ++n)
    assert(export_request(&p, 5, &q, n, &r) < 0);
  q.token = 1;
  assert(export_request(&p, 5, &q, 89, &r) < 0);
  q.token = 0;
  q.generation = 101;
  assert(export_request(&p, 5, &q, 89, &r) < 0);
  q.generation = 102;
  assert(!export_request(&p, 5, &q, 89, &r) && r.values == 16 &&
         r.token == 103);
  assert(export_request(&p, 5, &q, 89, &r) < 0);
  q.serial++;
  assert(!export_request(&p, 5, &q, 89, &r) && r.token == 103);
  q.serial++;
  q.body[8] = 2;
  assert(!export_request(&p, 5, &q, 89, &r) && r.business == 2 && !r.token);
  q = (struct khr_frame){.magic = 0x3152484b,
                         .major = 1,
                         .kind = 1,
                         .generation = 103,
                         .serial = 1,
                         .session = 1,
                         .method = 1,
                         .values = 20,
                         .input = 15,
                         .output = 2};
  p = (struct export_binding){.generation = 103};
  q.body[0] = 1;
  q.body[8] = 1;
  q.body[12] = 15;
  q.body[16] = 2;
  q.body[20] = 1;
  q.body[24] = 7;
  memcpy(q.body + 28, "version", 7);
  q.body[29] = 0;
  assert(!export_request(&p, 6, &q, 99, &r) && r.business == 2);
  q.serial++;
  q.body[29] = 'e';
  assert(export_request(&p, 6, &q, 99, &r) == EX_DEFERRED);
  assert(export_request(&p, 6, &q, 99, &r) < 0);
  assert(!export_finish(&p, &r, 2, (const uint8_t *)"test", 4));
  assert(r.values == 16 && r.output == 2 && r.body[12] == 1 &&
         !memcmp(r.body + 16, "te", 2));
  assert(export_finish(&p, &r, 2, (const uint8_t *)"test", 4) < 0);
}
