// Linux AArch64. CPU0 initiates each operation and verifies completion
// through a fresh sysfs descriptor. Resume must also schedule on CPU1.
static int online_state(char state) {
    const char *path = "/sys/devices/system/cpu/cpu1/online";
    long fd = open(path, 1);
    if (fd < 0) return 0;
    long written = sys(64, fd, (word)&state, 1, 0, 0);
    sys(57, fd, 0, 0, 0, 0);
    if (written != 1) return 0;
    fd = open(path, 0);
    if (fd < 0) return 0;
    char reply[2];
    long n = sys(63, fd, (word)reply, sizeof(reply), 0, 0);
    sys(57, fd, 0, 0, 0, 0);
    return n == 2 && reply[0] == state && reply[1] == '\n';
}

static int bind_cpu(unsigned int cpu) {
    word mask = 1ul << cpu;
    unsigned int actual = ~0u;
    return !sys(122, 0, sizeof(mask), (word)&mask, 0, 0) &&
           !sys(168, (word)&actual, 0, 0, 0, 0) && actual == cpu;
}

static int hotplug(void) {
    if (!bind_cpu(0) || !online_state('0')) return 0;
    word mask = 2;
    long offline = sys(122, 0, sizeof(mask), (word)&mask, 0, 0);
    if (!online_state('1')) return 0;
    return offline == -22 && bind_cpu(1) && bind_cpu(0);
}
