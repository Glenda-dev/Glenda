// One interrupt-safe FIFO for the private block completion. Queue and
// thread locks are local to the carrier. Hardware IRQs stay with the host.
#include <khi_waitq.inc>

static struct waitq completion;
int carrier_wait(thread_t thread, event64_t event) {
  if (thread != current_thread() || !event || !waitq_wait_possible(thread))
    return -1;
  if (completion.waitq_type == WQT_INVALID)
    waitq_init(&completion, WQT_QUEUE, SYNC_POLICY_FIFO);
  if (completion.waitq_type != WQT_QUEUE || !waitq_lock_try(&completion))
    return -1;
  bool queued = circle_queue_empty(&completion.waitq_queue) &&
                waitq_assert_wait64_locked(&completion, event, THREAD_ABORTSAFE,
                                           TIMEOUT_URGENCY_SYS_NORMAL, 0, 0,
                                           thread) == THREAD_WAITING &&
                thread->waitq.wq_q == &completion && thread->wait_event == event;
  waitq_unlock(&completion);
  return queued ? 0 : -1;
}

thread_t carrier_wake(event64_t event) {
  if (completion.waitq_type != WQT_QUEUE || !event || !waitq_lock_try(&completion))
    return THREAD_NULL;
  thread_t thread, found = THREAD_NULL;
  cqe_foreach_element_safe(thread, &completion.waitq_queue, wait_links) {
    if (thread->wait_event == event && thread->waitq.wq_q == &completion)
      found = thread;
  }
  waitq_unlock(&completion);
  // No concurrent remover can run under this single-CPU permit. Let
  // clear_wait pull the thread under its lock before calling thread_go.
  if (!found || clear_wait(found, THREAD_AWAKENED) != KERN_SUCCESS ||
      found->waitq.wq_q || found->wait_event != NO_EVENT64 ||
      !circle_queue_empty(&completion.waitq_queue))
    return THREAD_NULL;
  return found;
}
