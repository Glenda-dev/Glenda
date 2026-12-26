// Isolated Ethernet echo fixture for the VM1 initramfs. All constants and
// layouts below use the Linux AArch64 little-endian system call ABI.
static int network(void) {
    const word protocol = 0xb588; // htons(0x88b5)
    long fd = sys(198, 17, 3, protocol, 0, 0); // AF_PACKET, SOCK_RAW
    if (fd < 0) return 0;
    int ok = 0;
    struct {
        char name[16];
        union {
            unsigned int index;
            unsigned short flags;
            unsigned char address[24];
            word alignment;
        } value;
    } ifr = {.name = "eth0"};
    struct {
        unsigned short family, protocol;
        unsigned int index;
        unsigned short type;
        unsigned char kind, length, address[8];
    } local = {.family = 17, .protocol = protocol};
    static const unsigned char peer[6] = {2, 0, 0, 0, 0, 1};
    unsigned char frame[64], reply[128];
    if (sys(29, fd, 0x8933, (word)&ifr, 0, 0)) goto done; // SIOCGIFINDEX
    local.index = ifr.value.index;
    if (sys(29, fd, 0x8927, (word)&ifr, 0, 0)) goto done; // SIOCGIFHWADDR
    for (int i = 0; i < 6; ++i) {
        frame[i] = peer[i];
        frame[i + 6] = ifr.value.address[i + 2];
    }
    if (sys(29, fd, 0x8913, (word)&ifr, 0, 0)) goto done; // SIOCGIFFLAGS
    ifr.value.flags |= 1;
    if (sys(29, fd, 0x8914, (word)&ifr, 0, 0)) goto done; // SIOCSIFFLAGS
    if (sys(200, fd, (word)&local, sizeof(local), 0, 0)) goto done;
    frame[12] = 0x88;
    frame[13] = 0xb5;
    for (int i = 14; i < 64; ++i)
        frame[i] = i < 22 ? "VM1PING!"[i - 14] : i ^ 0x5a;
    if (sys(64, fd, (word)frame, sizeof(frame), 0, 0) != 64) goto done;
    struct { int fd; short events, revents; } poll = {(int)fd, 1, 0};
    word timeout[2] = {3, 0};
    if (sys(73, (word)&poll, 1, (word)timeout, 0, 0) != 1 || !(poll.revents & 1))
        goto done;
    if (sys(63, fd, (word)reply, sizeof(reply), 0, 0) != 64) goto done;
    for (int i = 0; i < 64; ++i) {
        unsigned char expected = i < 6 ? frame[i + 6] : i < 12 ? peer[i - 6] :
            i >= 14 && i < 22 ? "VM1PONG!"[i - 14] : frame[i];
        if (reply[i] != expected) goto done;
    }
    ok = 1;
done:
    sys(57, fd, 0, 0, 0, 0);
    return ok;
}
