#define _GNU_SOURCE
#include <sched.h>
#include <sys/syscall.h>
#include <unistd.h>

static char line[160];
static unsigned pos;
static void field(const char *name, unsigned long value) {
    char digits[24];
    unsigned n = 0;
    while (*name) line[pos++] = *name++;
    do {
        digits[n++] = (char)('0' + value%10);
        value /= 10;
    } while (value);
    while (n) line[pos++] = digits[--n];
}

int main(void) {
    unsigned long bit = 1UL << TARGET, full = (1UL << CPUS)-1;
    int narrow = 0, returned = 0;
    unsigned long before = 0, after = 0;
    if (PIN && syscall(SYS_sched_setaffinity, 0, sizeof(bit), &bit)) return 1;
    for (int n = 0; n < 512; n++) {
        unsigned long mask = 0;
        unsigned cpu = ~0U;
        if (syscall(SYS_sched_getaffinity, 0, sizeof(mask), &mask) != sizeof(mask)) return 2;
        if (syscall(SYS_getcpu, &cpu, NULL, NULL) || cpu >= CPUS) return 3;
        if (PIN) {
            if (mask != bit || cpu != TARGET) return 4;
        } else if (mask == full) {
            if (narrow) {
                returned++;
                after |= 1UL << cpu;
            } else {
                before |= 1UL << cpu;
            }
        } else if (mask == (full ^ bit) && mask && !returned) {
            narrow++;
        } else {
            return 5;
        }
        if (sched_yield()) return 6;
    }
    if (!PIN && CPUS > 1 && (!(before & bit) || !narrow ||
           (CLOSING ? returned != 0 : !(after & bit)))) return 7;
    field("SMP_CYCLE cpu=", TARGET);
    field(" pin=", PIN);
    field(" narrow=", narrow);
    field(" returned=", returned);
    field(" before=", before);
    field(" after=", after);
    line[pos++] = '\n';
    return write(1, line, pos) == (ssize_t)pos ? 0 : 8;
}
