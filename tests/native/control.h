// Linked only into the pressure fixture. All results come from B2.
static U refused_begin[4], preserved[12];
static unsigned pressure_stage;
static void fill_history(const U *b, U *take, U *event, U *out) {
  if (pressure_stage)
    return;
  U replay[8], last = 0;
  memcpy(preserved, out, sizeof preserved);
  // The oldest non-recyclable records are the join and this Take.
  // Fill the remaining 510 slots with 255 complete loader transactions.
  for (unsigned i = 0; i < 255; ++i) {
    U op[] = {lookup("rt.images"), ((U *)boot)[1], next_op(), image_generation};
    long load = __g_request(b[4], b[5], 2, (U)op, sizeof op, 0, 0);
    if (load <= 0 || (U)load <= last)
      __builtin_trap();
    last = load;
    op[2] = next_op();
    op[3] = last;
    if (__g_request(b[4], b[5], 5, (U)op, sizeof op, 0, 0))
      __builtin_trap();
  }
  U denied[] = {lookup("rt.images"), ((U *)boot)[1], next_op(), image_generation};
  memcpy(refused_begin, denied, sizeof denied);
  if (__g_request(b[4], b[5], 2, (U)denied, sizeof denied, 0, 0) != -5 ||
      __g_request(b[4], b[5], 1, (U)take, 48, replay, sizeof replay) ||
      memcmp(replay, event, sizeof replay) ||
      memcmp(preserved, out, sizeof preserved))
    __builtin_trap();
  pressure_stage = 1;
}

static void retry_after_ack(const U *b, U *out) {
  if (pressure_stage != 1)
    return;
  U *op = refused_begin;
  long load = __g_request(b[4], b[5], 2, (U)op, 32, 0, 0);
  if (load <= 0 || __g_request(b[4], b[5], 2, (U)op, 32, 0, 0) != load ||
      memcmp(preserved, out, sizeof preserved))
    __builtin_trap();
  op[2] = next_op();
  op[3] = load;
  if (__g_request(b[4], b[5], 5, (U)op, 32, 0, 0))
    __builtin_trap();
  pressure_stage = 2;
  static const char text[] = "GLENDA:CONTROL pinned=2 transactions=255 denied=5 replay=ok ack=ok retry=ok\n";
  extern long write(int, const void *, unsigned long);
  if (write(1, text, sizeof text - 1) != sizeof text - 1)
    __builtin_trap();
}

#include "signal-replay.h"
