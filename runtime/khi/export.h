#ifndef GLENDA_KHI_EXPORT_H
#define GLENDA_KHI_EXPORT_H
#include "khi.h"

// KHR1 wire scalars on little-endian AArch64. No pointer or authority
// handle occurs in the wire header. Values after the header are packed.
struct khr_frame {
  uint32_t magic;
  uint16_t major, kind;
  uint64_t generation, serial, session;
  uint32_t method, flags, values, input, output, business;
  uint64_t token;
  uint8_t body[4160];
};
_Static_assert(offsetof(struct khr_frame, body) == 64, "KHR1 layout");
struct export_binding {
  uint64_t generation, last, file, epoch, serial, token_index;
  uint32_t state;
};
enum { EX_NEW, EX_FILE, EX_AGENT, EX_CLOSED };
enum { EX_PROGRAM = 1, EX_DEFERRED = 1 };

// All inputs below are copies owned by the guest. Replies can be exposed
// only after exact-length validation and the completed program return.
static int same(const uint8_t *b, const char *value, unsigned n) {
  for (unsigned i = 0; i < n; ++i)
    if (b[i] != (uint8_t)value[i])
      return 0;
  return 1;
}
static void put_bytes(uint8_t *dst, const void *src, unsigned n) {
  for (unsigned i = 0; i < n; ++i)
    dst[i] = ((const uint8_t *)src)[i];
}

static int export_request(struct export_binding *port, unsigned id,
                          const struct khr_frame *q, unsigned n,
                          struct khr_frame *r) {
  if (n < 64 || n > sizeof(*q) || q->magic != 0x3152484b || q->major != 1 ||
      q->kind != 1 || q->generation != port->generation ||
      q->serial <= port->last || !q->session || q->business || q->token ||
      q->values > 64 || q->input > 4096 || q->output > 4096 ||
      n != 64 + q->values + q->input || q->flags > 1 || !q->method ||
      port->state == EX_CLOSED || port->state == EX_AGENT)
    return -1;
  port->last = q->serial;
  put_bytes((uint8_t *)r, q, 40);
  r->kind = 2;
  r->input = r->values = r->output = r->business = 0;
  r->token = 0;
  const uint32_t *v = (const uint32_t *)q->body;
  const uint64_t *u = (const uint64_t *)q->body;
  if (id == 5) {
    static const char content[] = "KHI read-only file\n";
    if (q->session == 1 && q->method == 1 && q->flags == 1 && q->values == 20 &&
        q->input == v[4] && !q->output && u[0] && u[1]) {
      if (q->input != 5 || !same(q->body + 20, "/motd", 5)) {
        r->business = 1;
        return 0;
      }
      if (port->state != EX_NEW &&
          (port->epoch != u[0] || port->serial != u[1])) {
        r->business = 2;
        return 0;
      }
      port->state = EX_FILE;
      port->epoch = u[0];
      port->serial = u[1];
      if (port->token_index >= UINT64_MAX - port->generation)
        return -2;
      port->file = port->generation + port->token_index + 1;
      r->values = 16;
      put_bytes(r->body, q->body, 16);
      r->token = port->file;
      return 0;
    }
    if (port->state != EX_FILE || q->session != port->file || q->flags ||
        q->input)
      return -2;
    if (q->method == 1 && q->values == 12 && v[2] == q->output) {
      uint64_t off = u[0], total = sizeof(content) - 1;
      unsigned amount = off >= total ? 0 : total - off;
      if (amount > q->output)
        amount = q->output;
      r->values = 4;
      r->output = amount;
      put_bytes(r->body, &amount, 4);
      if (amount)
        put_bytes(r->body + 4, content + off, amount);
      return 0;
    }
  } else if (id == 6 && q->session == 1 && !q->flags) {
    if (q->method == 1 && q->values == 20 && q->output && q->output == v[4] &&
        q->input == v[3]) {
      if (u[0] != EX_PROGRAM || v[2] != 1 || q->input != 15 || v[5] != 1 ||
          v[6] != 7 || !same(q->body + 28, "version", 7)) {
        r->business = 2;
        return 0;
      }
      port->state = EX_AGENT;
      return EX_DEFERRED;
    }
  } else
    return -3;
  if (q->method != 2 || q->values || q->output || q->input)
    return -4;
  port->state = EX_CLOSED;
  return 0;
}

static int export_finish(struct export_binding *port, struct khr_frame *r,
                         unsigned cap, const uint8_t *data, unsigned length) {
  if (port->state != EX_AGENT || !cap || cap > 4096 || length > 4096)
    return -1;
  uint32_t result[4] = {0, 0, length > cap ? cap : length, length > cap};
  r->values = 16;
  r->output = result[2];
  put_bytes(r->body, result, 16);
  put_bytes(r->body + 16, data, r->output);
  port->state = EX_NEW;
  return 0;
}
#endif
