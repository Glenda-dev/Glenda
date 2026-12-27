// Glenda target glue. Only the bootstrap path runs without an installed TP.
#include "pthread_impl.h"
#include <stdint.h>
#include <string.h>

typedef unsigned long U;
hidden void glenda_invoke(U, U, U, U, U, U, U *);
hidden int __g_checkpoint(U, U);
hidden long __g_request(U, U, U, U, U, void *, U);
hidden U __g_handle(U, U, const char *, U, const char *, U);
static U boot, bytes, initial_binding, heap, heap_end, current_break;
static unsigned initial_tid;
static U serial, image_generation, active_load, name_offset;
static const struct {
  const char *name, *protocol;
} services[] = {
    {"wait.word", "glenda.wait.Word@1.0.0"},
    {"wait.ready", "glenda.wait.Ready@1.0.0"},
    {"wait.pipe", "glenda.wait.Pipe@1.0.0"},
    {"wait.ports", "glenda.event.PortFactory@1.0.0"},
    {"unix.files", "glenda.unix.Files@1.0.0"},
    {"unix.process", "glenda.unix.Process@1.0.0"},
    {"unix.clock", "glenda.unix.Clock@1.0.0"},
    {"unix.memory", "glenda.unix.Memory@1.0.0"},
    {"unix.wait", "glenda.unix.Wait@1.0.0"},
    {"unix.socket", "glenda.unix.Socket@1.0.0"},
    {"rt.images", "glenda.runtime.Images@1.0.0"},
    {"rt.threads", "glenda.runtime.Threads@1.0.0"},
    {"rt.ports", "glenda.event.PortFactory@1.0.0"},
    {"rt.signals", "glenda.runtime.Signals@1.0.0"},
};
static U lookup(const char *name) {
  for (U i = 0; i < sizeof services / sizeof services[0]; i++) {
    if (!strcmp(name, services[i].name)) {
      const char *p = services[i].protocol;
      return __g_handle(boot, bytes, name, strlen(name), p, strlen(p));
    }
  }
  return 0;
}
static U next_op(void) {
  U op = __atomic_load_n(&serial, __ATOMIC_RELAXED);
  do {
    if (op == ~0UL)
      return 0;
  } while (!__atomic_compare_exchange_n(&serial, &op, op + 1, 0,
                                        __ATOMIC_RELAXED, __ATOMIC_RELAXED));
  return op + 1;
}
static long send(U proxy, U rx, const char *name, unsigned method,
                 const void *data, U n, void *result, U size, int record) {
  U target = lookup(name);
  if (!target)
    return -EACCES;
  U buf[8] = {target};
  U start = 8;
  if (record) {
    U op = next_op();
    if (!op)
      return -EOVERFLOW;
    buf[1] = ((U *)boot)[1];
    buf[2] = op;
    start = 24;
  }
  if (n > 64 - start)
    return -EINVAL;
  if (n)
    memcpy((char *)buf + start, data, n);
  return __g_request(proxy, rx, method, (U)buf, n + start, result, size);
}
static long call(const char *name, unsigned method, const void *data, U n,
                 void *result, U size, int record) {
  const U *b = __pthread_self()->g_binding;
  if (!b || b[0] != 0x131425547UL || b[1] != 64 || !b[2] || !b[3] || !b[4] ||
      !b[5] || b[6] != ((U *)b[5])[3])
    return -ESTALE;
  return send(b[4], b[5], name, method, data, n, result, size, record);
}
#include "movable.h"
#include "arena.h"

hidden int __g_wait_ports(void) {
  const volatile U *b = __pthread_self()->g_binding;
  return wait_child && b && b[8] == 0x131564d47UL && (b[9] & 8);
}

long __g_rpc(const char *name, unsigned method, const void *data, unsigned n) {
  // Only the local read-only page advertises this optional gate. Stop
  // before admission: the thread owns no wait slot or outstanding SQE.
  unsigned op = ~0U;
  if (method == 7 && n == 36)
    memcpy(&op, (const char *)data + 8, 4);
  if (((method == 6 || (op & ~128U) == 0) && !strcmp(name, "unix.wait")) ||
      (method == 36 && !strcmp(name, "unix.process"))) {
    pthread_t td = __pthread_self();
    const volatile U *b = td->g_binding;
    if (b && b[8] == 0x131564d47UL && (b[9] & 4)) {
      if (__g_checkpoint((U)b, td->g_tid))
        __builtin_trap();
      // The rebind VA is stable. Do not retain proxy or ring pointers.
      pthread_t resumed = __pthread_self();
      if (resumed != td || resumed->g_binding != b ||
          resumed->g_tid != b[2])
        __builtin_trap();
    }
  }
  if (method == 11 && n == 32 && wait_child &&
      __atomic_load_n(&wait_started, __ATOMIC_ACQUIRE) &&
      !strcmp(name, "unix.files") && __g_wait_ports() && lookup("wait.pipe")) {
    const char *v = data;
    unsigned fd = field32(v);
    if (fd >= 128 && fd < 192 && !field64(v + 16) && !field64(v + 24))
      return movable_wait(method, data, n);
  }
  if (wait_child && (method == 2 || method == 3 || method == 6 || method == 7) &&
      ((op & ~128U) == 0 || __atomic_load_n(&wait_started, __ATOMIC_ACQUIRE)) &&
      !strcmp(name, "unix.wait")) {
    const volatile U *b = __pthread_self()->g_binding;
    if (b && b[8] == 0x131564d47UL && (b[9] & 8))
      return movable_wait(method, data, n);
  }
  return call(name, method, data, n, 0, 0, 0);
}
long __g_brk(long end) {
  if ((U)end >= heap && (U)end <= heap_end)
    current_break = end;
  return current_break;
}
hidden long __g_init(U base, U len, U proxy, U rx, U *images, U *creds,
                     void *random) {
  boot = base;
  bytes = len;
  if (send(proxy, rx, "rt.images", 1, 0, 0, images, 64, 0) < 0 || !images[0] ||
      images[7])
    return -1;
  U thread[8];
  if (send(proxy, rx, "rt.threads", 1, 0, 0, thread, 64, 0) < 0 || !thread[0] ||
      !thread[4])
    return -1;
  initial_binding = thread[4];
  initial_tid = (unsigned)thread[1];
  if (!initial_tid || initial_tid >= 0x3fffffff)
    return -1;
  current_break = heap = ((U *)base)[4];
  if (((U *)base)[5] < 16384)
    return -1;
  image_generation = images[0];
  name_offset = ((U *)base)[5] - 4096;
  heap_end = heap + name_offset - 64 * 128;
  if (lookup("wait.ports")) {
    if (((U *)base)[5] != 16UL << 20 || !lookup("wait.word") ||
        !lookup("wait.ready"))
      return -1;
    heap_end -= 64 * 4096;
    wait_base = heap_end;
  }
  const volatile U *binding = (const volatile U *)initial_binding;
  if (binding[8] == 0x131564d47UL && (binding[9] & 4)) {
    if (((U *)base)[5] != 16UL << 20 || (heap_end & 4095))
      return -1;
    heap_end -= ARENA_PAGES * 4096;
    arena = heap_end;
  }
  for (unsigned i = 0; i < 4; i++) {
    long r = send(proxy, rx, "unix.process", 11, &i, 4, 0, 0, 0);
    if (r < 0)
      return -1;
    creds[i] = r;
  }
  U args[] = {(U)random, 16, 0};
  return send(proxy, rx, "unix.clock", 15, args, 20, 0, 0, 0) == 16 ? 0 : -1;
}
// The static CRT may need more than musl's inline TLS before TP exists.
// The initial heap grant is zeroed. Reserve from its top, outside brk and
// below the result slots. This first TLS allocation lasts until exit.
hidden void *__g_initial_tls(U size) {
  if (size > heap_end - current_break || size > ~0UL - 4095)
    __builtin_trap();
  size = (size + 4095) & ~4095UL;
  if (size > heap_end - current_break)
    __builtin_trap();
  heap_end -= size;
  return (void *)heap_end;
}
hidden int __g_initial_thread(pthread_t td) {
  td->g_tid = td->tid = initial_tid;
  td->g_binding = (void *)initial_binding;
  return 0;
}
static void close_join_port(void) {
  pthread_t td = __pthread_self();
  if (!td->g_port)
    return;
  const U *b = td->g_binding;
  U shutdown[] = {td->g_port, ((U *)boot)[1], next_op()};
  if (__g_request(b[4], b[5], 9, (U)shutdown, 24, 0, 0) == 0)
    td->g_port = 0;
}
hidden int __g_last(void) {
  close_join_port();
  U value = (U)__pthread_self()->result;
  long result = call("rt.threads", 9, &value, 8, 0, 0, 1);
  if (result < 0)
    __builtin_trap();
  return result != 0;
}
_Noreturn void __g_exit(int code, int group) {
  const U *binding = __pthread_self()->g_binding;
  U rx = binding[5], result[3];
  close_join_port();
  if (group) {
    unsigned args[] = {code, 1};
    __g_rpc("unix.process", 5, args, 8);
  } else {
    U value = (U)__pthread_self()->result;
    call("rt.threads", 9, &value, 8, 0, 0, 1);
  }
  glenda_invoke(((U *)rx)[33], 0x526, (U)code, 0, 0, 0, result);
  __builtin_trap();
}
hidden int __g_start(int (*entry)(void *), void *arg, void *stack, size_t size,
                     pthread_t td) {
  U args[] = {(U)entry, (U)arg, (U)stack, size,
              ((U)(2 | (td->detach_state == DT_DETACHED)) << 32)};
  U info[8];
  long r = call("rt.threads", 2, args, 40, info, 64, 1);
  if (r < 0)
    return r;
  if (!info[0] || !(unsigned)info[1] || !info[4] || info[2] != (U)entry ||
      info[3] != (U)arg) {
    call("rt.threads", 4, info, 8, 0, 0, 1);
    return -EINVAL;
  }
  if (info[5] != (U)TP_ADJ(td)) {
    call("rt.threads", 4, info, 8, 0, 0, 1);
    return -EINVAL;
  }
  td->g_tid = info[0];
  td->tid = (unsigned)info[1];
  td->g_binding = (void *)info[4];
  r = call("rt.threads", 3, info, 8, 0, 0, 1);
  if (r < 0) {
    call("rt.threads", 4, info, 8, 0, 0, 1);
    return r;
  }
  if (wait_child)
    __atomic_store_n(&wait_started, 1, __ATOMIC_RELEASE);
  return td->tid;
}

// Only ldso's write lock can reach stage/finish. Its in-buffer lives outside
// mallocng's break and remains valid until the synchronous receipt arrives.

hidden long __g_stage(const char *name, U *obj) {
  U n = strlen(name);
  if (!n || n > 255 || strchr(name, '/'))
    return -EINVAL;
  if (!active_load) {
    long r = call("rt.images", 2, &image_generation, 8, 0, 0, 1);
    if (r <= 0)
      return r ? r : -EINVAL;
    active_load = (U)r;
  }
  memcpy((void *)(heap + name_offset), name, n);
  struct __attribute__((packed)) {
    U load;
    unsigned n;
    U memory, offset;
  } req = {active_load, n, ((U *)boot)[3], name_offset};
  return call("rt.images", 3, &req, sizeof req, obj, 64, 1);
}
hidden int __g_finish(int commit) {
  if (!active_load)
    return 0;
  long r = call("rt.images", commit ? 4 : 5, &active_load, 8, 0, 0, 1);
  if (r < 0)
    return -1;
  active_load = 0;
  return 0;
}

// New threads have no inherited local IPC authority. Enter with fresh B0..B3
// and obtain the current thread's descriptor before calling musl start().
#ifdef __x86_64__
__asm__(".text\n.global __glenda_thread_start\n.type "
        "__glenda_thread_start,@function\n__glenda_thread_start:\ncall "
        "__glenda_thread_start_c\nud2");
#define __glenda_thread_start __glenda_thread_start_c
#endif
_Noreturn void __glenda_thread_start(U base, U len, U proxy, U rx) {
  U info[8], result[3];
  if (base == boot && len == bytes &&
      send(proxy, rx, "rt.threads", 1, 0, 0, info, 64, 0) == 0 && info[2] &&
      info[3] && info[4] && info[5] && *(U *)info[3] == info[5]) {
    if (__set_thread_area((void *)info[5]) < 0)
      __builtin_trap();
    pthread_t self = __pthread_self();
    if (self->g_binding == (void *)info[4] && self->g_tid == info[0] &&
        self->tid == (unsigned)info[1]) {
      ((int (*)(void *))info[2])((void *)info[3]);
    }
  }
  glenda_invoke(((U *)rx)[33], 0x526, 127, 0, 0, 0, result);
  __builtin_trap();
}

// Enter only after the interrupted producer has acknowledged its completion.
// Signals.take selects one service-owned receipt, including the original
// sender.
#ifdef __x86_64__
__asm__(".text\n.global __glenda_signal_start\n.type "
        "__glenda_signal_start,@function\n__glenda_signal_start:\ncall "
        "__glenda_signal_start_c\nud2");
#define __glenda_signal_start __glenda_signal_start_c
#endif
_Noreturn void __glenda_signal_start(U sig, U handler, U flags, U sender) {
  int saved = errno;
  U data[4];
  if (handler <= 1 || call("rt.signals", 2, 0, 0, data, 32, 1) != 0 ||
      !data[0] || (unsigned)data[1] != sig || (unsigned)data[2] != sender)
    __builtin_trap();
  U id = __pthread_self()->g_tid;
  if (id && id <= 64)
    __atomic_store_n(&delivered_signal[id-1], data[0], __ATOMIC_RELEASE);
  if (flags & SA_SIGINFO) {
    siginfo_t info = {0};
    info.si_signo = sig;
    info.si_code = (int)(data[1] >> 32);
    info.si_pid = sender;
    info.si_uid = data[2] >> 32;
    if (sig == SIGCHLD)
      info.si_status = (int)data[3];
    else
      info.si_value.sival_ptr = (void *)data[3];
    ((void (*)(int, siginfo_t *, void *))handler)(sig, &info, 0);
  } else
    ((void (*)(int))handler)(sig);
  errno = saved;
  call("rt.signals", 3, data, 8, 0, 0, 1);
  __builtin_trap();
}

// Each joining thread has one private one-place Port. Its result and
// loader scratch are outside the allocator's break. The address supplied
// to the provider is a relative range of the initial heap capability.
hidden int __g_wait_exited(pthread_t td) {
  pthread_t self = __pthread_self();
  const U *b = self->g_binding;
  if (!b || !b[2] || b[2] > 0x3ffffffe || !td->g_binding)
    return ESRCH;
  if (!self->g_port) {
    unsigned capacity = 1;
    long grant = call("rt.ports", 1, &capacity, 4, 0, 0, 1);
    if (grant < 0x10000 || grant >= 0x80000000L)
      return EAGAIN;
    self->g_port = grant;
  }
  U offset = name_offset - 128 * (1 + (b[2] - 1) % 64), port = self->g_port;
  U *out = (void *)(heap + offset);
  memset(out, 0, 96);
  U epoch = ((U *)boot)[1], seq = next_op();
  U req[8] = {lookup("rt.threads"), epoch,  seq, port,
              ((U *)boot)[3],       offset, 96};
  memcpy((char *)req + 52, &td->g_tid, 8);
  long r = __g_request(b[4], b[5], 6, (U)req, 60, 0, 0);
  if (r < 0)
    return r == -12 ? EDEADLK : r == -3 ? ESRCH : EINVAL;
  // musl already slept on detach_state. Only the short final transition
  // from retire to carrier departure may still be pending.
  U query[] = {port, epoch, seq};
  do {
    r = __g_request(b[4], b[5], 7, (U)query, 24, 0, 0);
  } while (r == 2);
  if (r != 3)
    return EIO;
  U take[] = {port, epoch, next_op(), 0, 0, 48}, event[8];
  if (__g_request(b[4], b[5], 1, (U)take, 48, event, 64) < 0 || !event[0] ||
      event[1] != 1 || event[2] != epoch || event[3] != seq || event[4] ||
      event[5] != 2 || event[6] != 1 || event[7])
    return EIO;
  U ack[] = {port, event[0]};
  if (out[9] || out[10] || out[11] ||
      __g_request(b[4], b[5], 3, (U)ack, 16, 0, 0) < 0)
    return EIO;
  td->result = (void *)out[8];
  return 0;
}
hidden int __g_manage(pthread_t t, unsigned op) {
  U id = t->g_tid;
  long r = call("rt.threads", op, &id, 8, 0, 0, 1);
  return r < 0 ? (r == -3 ? ESRCH : EINVAL) : 0;
}

// A detached thread cannot unmap its own stack. A later creator may
// reclaim it only once the carrier has reported actual departure.
static struct {
  void *base;
  size_t len;
  U id;
} deferred[128];
static void defer(U id, void *base, size_t len) {
  if (!base || !id)
    return;
  // Keep a second bank for a new occupant when the old stack is still
  // being retired. Publish the saved logical id only after both fields.
  for (U i = (id - 1) % 64; i < 128; i += 64) {
    U empty = 0;
    if (__atomic_compare_exchange_n(&deferred[i].id, &empty, ~0UL, 0,
                                    __ATOMIC_ACQ_REL, __ATOMIC_RELAXED)) {
      deferred[i].len = len;
      deferred[i].base = base;
      __atomic_store_n(&deferred[i].id, id, __ATOMIC_RELEASE);
      return;
    }
  }
  __builtin_trap();
}
hidden void __g_defer(void *base, size_t len) {
  defer(__pthread_self()->g_tid, base, len);
}
hidden int __g_detach(pthread_t td) {
  U id = td->g_tid;
  void *base = td->map_base;
  size_t len = td->map_size;
  int rc = __g_manage(td, 7);
  if (rc)
    return rc;
  if (a_cas(&td->detach_state, DT_JOINABLE, DT_DETACHED) != DT_JOINABLE)
    defer(id, base, len);
  return 0;
}
hidden void __g_reap(void) {
  for (U i = 0; i < 128; i++) {
    U id = __atomic_load_n(&deferred[i].id, __ATOMIC_ACQUIRE);
    if (!id || id == ~0UL)
      continue;
    U state[3];
    if (!call("rt.threads", 5, &id, 8, state, 24, 0) &&
        (unsigned)state[0] == 5 &&
        __atomic_compare_exchange_n(&deferred[i].id, &id, ~0UL, 0,
                                    __ATOMIC_ACQ_REL, __ATOMIC_RELAXED)) {
      void *base = deferred[i].base;
      size_t len = deferred[i].len;
      __atomic_store_n(&deferred[i].id, 0, __ATOMIC_RELEASE);
      __syscall(SYS_munmap, base, len);
    }
  }
}

// The child has a fresh authenticated client epoch. No inherited operation
// number belongs to it, and no other inherited thread can retire a stack.
hidden void __g_fork_child(void) {
  serial = 0;
  memset(deferred, 0, sizeof deferred);
  memset(wait_ports, 0, sizeof wait_ports);
  wait_started = 0;
  wait_child = wait_base != 0;
}
