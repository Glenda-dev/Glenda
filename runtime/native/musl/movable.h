// Optional Glenda waiting adapter. GNA1 grants, the local GMV1 gate and a
// completed fork are all required. Heap pages are disjoint from the allocator,
// the join records and dynamic-loader scratch.
static U wait_base, wait_ports[64];
static int wait_child, wait_started;

static long wait_invoke(unsigned method, const void *msg, U len, void *out,
                        U bytes) {
  const volatile U *b = __pthread_self()->g_binding;
  return __g_request(b[4], b[5], method, (U)msg, len, out, bytes);
}

static U field64(const char *p) {
  U v;
  memcpy(&v, p, sizeof v);
  return v;
}
static unsigned field32(const char *p) {
  unsigned v;
  memcpy(&v, p, sizeof v);
  return v;
}
static void relative(U *area, U ns) {
  area[0] |= 1UL << 32;
  area[1] = ns;
}

#include "levels.h"

// Only lengths cross the local gate. The addresses stay on the caller's
// movable stack until the matching saved batch is ready for delivery.
struct pipe_vector {
  U address, length;
};

static long pipe_input(struct pipe_vector *vectors, const char *args, U *area,
                       U *req) {
  U count = field32(args + 12), addr = field64(args + 4);
  if (!count || count > 64)
    return -EINVAL;
  if (!addr || addr > ~0UL - 16 * count)
    return -EFAULT;
  memcpy(vectors, (void *)addr, 16 * count);
  U input = 16 + count * 8, total = 0;
  for (U i = 0; i < count; i++) {
    U a = vectors[i].address, n = vectors[i].length;
    if (n > 4000 - input - total)
      return -EMSGSIZE;
    if (n && (!a || a > ~0UL - n ||
              (a < wait_base + 64 * 4096 && a + n > wait_base)))
      return -EFAULT;
    area[14 + i] = n;
    total += n;
  }
  relative(area, 0);
  area[3] = input | (total << 32);
  area[12] = count << 32;
  area[13] = 0;
  req[0] = lookup("wait.pipe");
  req[6] = (96 + input + total) | ((U)field32(args) << 32);
  req[7] = total;
  return count;
}

static void pipe_deliver(const struct pipe_vector *vectors, U count,
                         const U *area, U bytes) {
  const char *cursor = (const char *)(area + 14 + count);
  for (U i = 0; i < count && bytes; i++) {
    U n = vectors[i].length < bytes ? vectors[i].length : bytes;
    if (n)
      memcpy((void *)vectors[i].address, cursor, n);
    bytes -= n;
    cursor += n;
  }
  if (bytes)
    __builtin_trap();
}

static long movable_wait(unsigned method, const char *args, U n) {
  pthread_t td = __pthread_self();
  U id = td->g_tid;
  if (!wait_base || !id || id > 64 || td->g_binding[2] != id)
    return -ESTALE;
  // A handler must never borrow an interrupted wait's result area.
  if (__atomic_load_n(&masked_wait[id-1], __ATOMIC_ACQUIRE))
    return -EAGAIN;
  U *area = (void *)(wait_base + (id - 1) * 4096);
  U epoch = ((U *)boot)[1], seq = next_op();
  if (!seq)
    return -EOVERFLOW;
  U port = wait_ports[id - 1];
  if (!port) {
    unsigned capacity = 1;
    long r = call("wait.ports", 1, &capacity, 4, 0, 0, 1);
    // Only a definite PortError.Unsupported from the unpublished factory
    // permits the original synchronous operation. No Word/Ready was sent.
    // Do not cache this decision. The next call may have a live carrier.
    if (r == -4)
      return call(method == 11 ? "unix.files" : "unix.wait", method, args, n, 0, 0, 0);
    if (r < 0)
      return r;
    wait_ports[id - 1] = port = r;
  }
  U req[8] = {0, epoch, seq, port, ((U *)boot)[3], (U)area - heap, 96};
  unsigned registration, size;
  U output = 0;
  memset(area, 0, 96);
  struct levels levels = {0};
  struct pipe_vector vectors[64];
  U vector_count = 0;
  if (method == 11) {
    long count = pipe_input(vectors, args, area, req);
    if (count < 0)
      return count;
    vector_count = count;
    size = 64;
    registration = 1;
  } else if (method==2 || method==3) {
    if (!level_encode(&levels,method,args,n,area))
      return call("unix.wait",method,args,n,0,0,0);
    if (levels.timed)
      relative(area,levels.ns);
    area[3] = levels.input | ((U)levels.output<<32);
    req[6] += levels.input + levels.output;
    req[6] |= (U)levels.count << 32;
    req[0] = lookup("wait.ready");
    registration = method-1;
    size=56;
  } else if (method == 7 && n == 36) {
    unsigned flags = field32(args + 8), op = flags & ~128U;
    U extra = field64(args + 16);
    if (flags & 128)
      area[0] = 1;
    if (!op) {
      registration = 1;
      if (extra) {
        const U *ts = (const U *)extra;
        if (ts[0] > 9223372035UL || ts[1] >= 1000000000UL)
          return -EINVAL;
        relative(area, ts[0] * 1000000000UL + ts[1]);
      }
    } else if (op == 1) {
      registration = 2;
    } else if (op == 3 || op == 4) {
      registration = 3;
      area[3] = 16;
      area[12] = field64(args + 24);
      area[13] = (unsigned)extra;
      if (op == 4) {
        area[0] |= 2;
        area[13] |= (U)field32(args + 32) << 32;
      }
      req[6] += 16;
    } else {
      return -ENOSYS;
    }
    req[0] = lookup("wait.word");
    memcpy((char *)req + 52, args, 8);
    memcpy((char *)req + 60, args + 12, 4);
    size = 64;
  } else if (method == 6 && n == 44 && field32(args + 40) == 1 &&
             !field64(args + 24)) {
    int count = field32(args + 12), timeout = field32(args + 16);
    output = field64(args + 4);
    if (count <= 0 || !output)
      return -EINVAL;
    if (count > 333)
      count = 333;
    if (timeout >= 0)
      relative(area, (U)timeout * 1000000);
    area[3] = (U)(12 * count) << 32;
    req[6] += 12 * count;
    req[0] = lookup("wait.ready");
    memcpy((char *)req + 52, args, 4);
    memcpy((char *)req + 56, &count, 4);
    registration = 3;
    size = 60;
  } else {
    return -EINVAL;
  }
  long installed = level_install(&levels, id);
  if (installed)
    return installed;
  long rc = wait_invoke(registration, req, size, 0, 0);
  if (method == 11 && rc == -4)
    return call("unix.files", method, args, n, 0, 0, 0);
  if (rc < 0) {
    level_restore(&levels, id);
    return rc == -7 ? -EAGAIN : rc == -2 ? -EACCES : -EINVAL;
  }
  // The registration belongs to the original logical thread. Checkpoint
  // between completed IPC requests only. A new carrier queries exactly the
  // same operation, never resubmits it and never resets its budget.
  U query[3] = {port, epoch, seq};
  int cancelling = 0;
  for (;;) {
    if (!cancelling && (level_interrupted(&levels, id) ||
        (((method == 7 && registration == 1) || levels.count) &&
         td->canceldisable == PTHREAD_CANCEL_MASKED &&
         __atomic_load_n(&td->cancel, __ATOMIC_ACQUIRE)))) {
      // A cancel races the original wake. Only the claimed terminal
      // result decides whether musl must relock and run cleanup.
      long status = wait_invoke(6, query, sizeof query, 0, 0);
      if (status && status != -11)
        __builtin_trap();
      cancelling = 1;
    }
    rc = wait_invoke(7, query, sizeof query, 0, 0);
    if (rc == 3)
      break;
    if (rc != 2 || __g_checkpoint((U)td->g_binding, id) ||
        __pthread_self() != td || td->g_binding[2] != id)
      __builtin_trap();
  }
  U take[] = {port, epoch, next_op(), 0, 0, 48}, event[8];
  if (wait_invoke(1, take, sizeof take, event, 64) || !event[0] ||
      event[1] != 1 || event[2] != epoch || event[3] != seq || event[4] ||
      event[7])
    __builtin_trap();
  U ack[] = {port, event[0]};
  if (cancelling && event[5] == (2UL | ((U)-13 << 32)) && !event[6]) {
    if (wait_invoke(3, ack, sizeof ack, 0, 0))
      __builtin_trap();
    level_restore(&levels, id);
    return -EINTR;
  }
  if (event[5] != 2 || event[6] != 1)
    __builtin_trap();
  long result = area[8];
  U error = area[9], used = area[11];
  if (vector_count) {
    U flags = error >> 32;
    error = (unsigned)error;
    if (flags > 1 || (flags && (result || error)) || error > 133 ||
        (error ? (result != -1 || used) : (result < 0 || used != (U)result)) ||
        used > req[7] || area[10] != used)
      __builtin_trap();
    pipe_deliver(vectors, vector_count, area, used);
  } else if (area[10] || error > 133 || (error ? result != -1 : result < 0) ||
      used != (error ? 0 : levels.count ? levels.output : output ? 12UL * result : 0) || used > (area[3] >> 32))
    __builtin_trap();
  if (levels.count && !error)
    level_deliver(&levels,method,area);
  if (output && !error) {
    for (U i = 0; i < (U)result; i++) {
      char *src = (char *)area + 96 + i * 12;
#ifdef __x86_64__
      memcpy((char *)output + i * 12, src, 12);
#else
      memcpy((char *)output + i * 16, src, 4);
      memcpy((char *)output + i * 16 + 8, src + 4, 8);
#endif
    }
  }
  if (wait_invoke(3, ack, sizeof ack, 0, 0))
    __builtin_trap();
  level_restore(&levels, id);
  return error ? -(long)error : result;
}
