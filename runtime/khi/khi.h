#ifndef GLENDA_KHI_H
#define GLENDA_KHI_H

#include <stddef.h>
#include <stdint.h>

enum {
  KHI_YIELD = 0xc6004700u,
  KHI_IDLE,
  KHI_LEAVE,
  KHI_NOTIFY,
};

enum {
  KHI_ACCEPT = 1,
  KHI_DEVICE_NEXT,
  KHI_DEVICE_INFO,
  KHI_FEATURES,
  KHI_QUEUE_SET,
  KHI_DEVICE_STATE,
  KHI_DEVICE_ACK,
  KHI_EVENT_ACK,
  KHI_TIMER,
  KHI_IPI,
  KHI_CPU_START,
  KHI_POLL,
  KHI_CANCEL,
  KHI_FORGET,
  KHI_REGION,
  KHI_DMA_MAP,
  KHI_DMA_UNMAP,
  KHI_IRQ
};

struct khi_event {
  uint64_t stamp, seq, pending, deadline, catalog, cpu_gen, flags, reserved;
};

struct khi_desc {
  uint64_t addr;
  uint32_t length;
  uint16_t flags, next;
};

struct khi_context {
  uintptr_t ram;
  uint64_t instance, generation, counter_hz, offered, catalog;
  uint64_t desc, avail, used, pool, events;
  uint64_t published, reaped, masked;
  uint64_t inflight[32], prepared[32], reservation;
  unsigned producer;
};

// This adapter supports the single-CPU, 64-descriptor VM1 profile. A carrier
// must authorize and pin the mappings before entering the adapter.
int khi_binding(const uint64_t *b, uintptr_t tls, uint64_t size);
int khi_open(struct khi_context *ctx, uintptr_t ram, const void *block,
             uint64_t length);
int khi_event_read(const struct khi_context *ctx, struct khi_event *out);
uint64_t khi_visible(const struct khi_context *ctx);
// Tickets are private to the caller and this open context. A busy queue (-7)
// never waits behind a descheduled producer. Retry commit or discard with
// the same ticket. A successful commit consumes it and returns the wire seq.
int khi_prepare(struct khi_context *ctx, uint64_t *ticket, uint32_t op,
                uint64_t target, uint64_t generation, uint64_t a,
                uint64_t b, uint64_t c, uint64_t d);
int khi_commit(struct khi_context *ctx, uint64_t ticket, uint64_t *seq);
int khi_discard(struct khi_context *ctx, uint64_t ticket);
int khi_submit(struct khi_context *ctx, uint32_t op, uint64_t target,
               uint64_t generation, uint64_t a, uint64_t b, uint64_t c,
               uint64_t d);
int khi_reap(struct khi_context *ctx, uint64_t reply[8]);
void *khi_view(const struct khi_context *ctx, uint64_t gpa, uint64_t size);
void khi_publish(uint16_t *index, uint16_t value);
uint16_t khi_acquire(const uint16_t *index);

#endif
