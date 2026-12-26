// A single interrupt-safe FIFO, protected by the carrier permit. Use the
// upstream wait-link transitions directly. No hardware IRQ mask changes
// or waitq sets are needed for this point-to-point completion.
#include <kern/waitq.c>

static struct waitq completion;
int carrier_wait(thread_t thread, event64_t event) {
  if (thread != current_thread() || !event || !waitq_wait_possible(thread))
    return -1;
  if (completion.waitq_type == WQT_INVALID) {
    completion.waitq_type = WQT_QUEUE;
    completion.waitq_fifo = true;
    circle_queue_init(&completion.waitq_queue);
  }
  if (completion.waitq_type != WQT_QUEUE ||
      !circle_queue_empty(&completion.waitq_queue) ||
      thread_mark_wait_locked(thread, THREAD_ABORTSAFE) != THREAD_WAITING)
    return -1;
  waitq_thread_insert(&completion, thread, &completion, event);
  return thread->waitq.wq_q == &completion ? 0 : -1;
}

thread_t carrier_wake(event64_t event) {
  if (completion.waitq_type != WQT_QUEUE)
    return THREAD_NULL;
  thread_t thread;
  cqe_foreach_element_safe(thread, &completion.waitq_queue, wait_links) {
    if (thread->wait_event != event || thread->waitq.wq_q != &completion)
      continue;
    waitq_thread_remove(&completion, thread);
    if (!(thread->state & TH_WAKING) || thread->waitq.wq_q ||
        !circle_queue_empty(&completion.waitq_queue))
      return THREAD_NULL;
    return thread;
  }
  return THREAD_NULL;
}
