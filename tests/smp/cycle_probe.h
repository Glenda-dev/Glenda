// All channels are process-private, and only Linux's unused sched_yield
// arguments carry a witness. Scheduling decisions remain with the OS.
#include <stdint.h>
#include <stdatomic.h>
#include <unistd.h>
#include <sys/syscall.h>
static atomic_uint owner, challenge, reply;
__attribute__((noinline,used)) void cycle_compute(void) {
    for (unsigned n = 0; n < 8000000; n++) {
        unsigned round = atomic_load_explicit(&challenge, memory_order_acquire);
        atomic_store_explicit(&reply, round, memory_order_release);
    }
}
static void probe(unsigned cpu, unsigned tid) {
    unsigned id = 0;
    if (cpu == TARGET && atomic_compare_exchange_strong(&owner, &id, tid)) {
        cycle_compute();
        atomic_store(&owner, 0);
    } else if (cpu != TARGET && (id = atomic_load(&owner))) {
        unsigned token = atomic_fetch_add(&challenge, 1) + 1;
        for (unsigned n = 0; n < 100000; ++n) {
            if (atomic_load(&reply) == token && atomic_load(&owner) == id) {
                if (syscall(SYS_sched_yield, 0x474c4359434c4531UL,
                            (unsigned long)id, (unsigned long)token)) _exit(27);
                return;
            }
        }
    }
}
