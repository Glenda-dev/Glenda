// Inspect the private table before either user task can register a range.
#include <kern/restartable.c>

bool carrier_restartable_ready(void) {
  for (size_t i = 0; i < RR_HASH_SIZE; ++i)
    if (!queue_empty(&rr_hash[i]) ||
        queue_last(&rr_hash[i]) != (queue_entry_t)&rr_hash[i])
      return false;
  return true;
}
