// Checked local fork. A record can prevent a fork but is never an authority
// for mapping memory. The lock spans only the final check and snapshot.
// Atfork handlers and potentially blocking mutex operations run outside it.
#include "pthread_impl.h"

#include "lock.h"
#include <glenda/fork.h>

struct record {
  uintptr_t base, end;
  uint64_t generation;
  unsigned category, kind, busy;
};
enum { CUSTOM, MUTEX, COND };
static struct record records[512];
static volatile int guard[1];
static uint64_t last;

static int add(uintptr_t base, size_t len, unsigned category, unsigned kind,
               unsigned busy, uint64_t *id) {
  if (!base || !len || len > UINTPTR_MAX - base || !id || category < 1 ||
      category > 4)
    return EINVAL;
  uintptr_t end = base + len;
  LOCK(guard);
  struct record *free = 0;
  int err = 0;
  for (unsigned i = 0; i < sizeof records / sizeof records[0]; i++) {
    struct record *r = records + i;
    if (!r->generation) {
      if (!free)
        free = r;
      continue;
    }
    if (base < r->end && r->base < end) {
      if (kind && kind == r->kind && base == r->base && end == r->end) {
        if (r->busy == UINT32_MAX)
          err = EAGAIN;
        else {
          r->busy += busy;
          *id = r->generation;
        }
      } else
        err = EEXIST;
      goto done;
    }
  }
  if (!free || last == UINT64_MAX) {
    err = EAGAIN;
    goto done;
  }
  *free = (struct record){base, end, ++last, category, kind, busy};
  *id = last;
done:
  UNLOCK(guard);
  return err;
}
int glenda_fork_register(void *obj, size_t len, uint32_t category,
                         uint32_t adapter, uint64_t *id) {
  if (category == GLENDA_FORK_REBUILD)
    return adapter ? ENOTSUP : EINVAL;
  if (adapter)
    return EINVAL;
  return add((uintptr_t)obj, len, category, CUSTOM, 0, id);
}
int glenda_fork_unregister(uint64_t id) {
  if (!id)
    return EINVAL;
  int err = ENOENT;
  LOCK(guard);
  for (unsigned i = 0; i < sizeof records / sizeof records[0]; i++) {
    struct record *r = records + i;
    if (r->generation == id && r->kind == CUSTOM) {
      r->generation = 0;
      err = 0;
      break;
    }
  }
  UNLOCK(guard);
  return err;
}
hidden int __g_track(void *p, int cond, int busy) {
  int shared = cond ? !!((pthread_cond_t *)p)->_c_shared
                    : !!(((pthread_mutex_t *)p)->_m_type & 128);
  if (shared)
    return 0;
  uint64_t id;
  return add((uintptr_t)p,
             cond ? sizeof(pthread_cond_t) : sizeof(pthread_mutex_t),
             GLENDA_FORK_COPY, cond ? COND : MUTEX, busy, &id);
}
hidden int __g_release(void *p, int destroy) {
  int err = 0;
  LOCK(guard);
  for (unsigned i = 0; i < sizeof records / sizeof records[0]; i++) {
    struct record *r = records + i;
    if (r->generation && r->kind && r->base == (uintptr_t)p) {
      if (destroy && r->busy)
        err = EBUSY;
      else if (destroy)
        r->generation = 0;
      else if (r->busy)
        r->busy--;
      break;
    }
  }
  UNLOCK(guard);
  return err;
}
static int lock_private(pthread_mutex_t *m, const struct timespec *ts,
                        unsigned mode) {
  int rc = __g_track(m, 0, 1);
  if (rc)
    return rc;
  rc = mode == 0   ? __pthread_mutex_lock(m)
       : mode == 1 ? __pthread_mutex_trylock(m)
                   : __pthread_mutex_timedlock(m, ts);
  if (rc)
    __g_release(m, 0);
  return rc;
}
int pthread_mutex_lock(pthread_mutex_t *m) { return lock_private(m, 0, 0); }
int pthread_mutex_trylock(pthread_mutex_t *m) { return lock_private(m, 0, 1); }
int pthread_mutex_timedlock(pthread_mutex_t *m, const struct timespec *ts) {
  return lock_private(m, ts, 2);
}
int pthread_mutex_unlock(pthread_mutex_t *m) {
  int rc = __pthread_mutex_unlock(m);
  if (!rc)
    __g_release(m, 0);
  return rc;
}
hidden int __g_participants(void);
hidden int __g_check_fork(int commit) {
  int result = 0;
  if (libc.threads_minus_1 && !__g_participants())
    return ENOTSUP;
  LOCK(guard);
  for (unsigned i = 0; i < sizeof records / sizeof records[0]; i++) {
    struct record *r = records + i;
    if (!r->generation)
      continue;
    if (r->category == GLENDA_FORK_DENY) {
      result = ENOTSUP;
      break;
    }
    if (libc.threads_minus_1 && r->busy) {
      result = EAGAIN;
      break;
    }
  }
  if (result || !commit)
    UNLOCK(guard);
  return result;
}
hidden void __g_after_fork(int child) {
  if (child)
    a_store(guard, 0);
  else
    UNLOCK(guard);
}
