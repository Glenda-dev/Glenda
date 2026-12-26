// Dynamic musl interface enumeration and a read-only rtnetlink policy check.
// Run only inside the disposable Alpine guest prepared by rtnetlink.py.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <ifaddrs.h>
#include <net/if.h>
#include <net/route.h>
#include <netpacket/packet.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "rtnetlink line %d: %s errno=%d\n", __LINE__, #c, errno); exit(1); } } while (0)

static const char *const names[] = {"lo", "eth0"};

static uint32_t ip(const struct sockaddr *sa)
{
    struct sockaddr_in addr;
    CHECK(sa && sa->sa_family == AF_INET);
    memcpy(&addr, sa, sizeof(addr));
    return ntohl(addr.sin_addr.s_addr);
}

static void interfaces(int fd)
{
    struct if_nameindex *list = if_nameindex();
    CHECK(list);
    unsigned mask = 0;
    for (struct if_nameindex *item = list; item->if_index; ++item) {
        unsigned n = item->if_index;
        CHECK(n <= 2 && !(mask & (1u << n)) && !strcmp(names[n-1], item->if_name));
        mask |= 1u << n;
    }
    CHECK(mask == 6);
    if_freenameindex(list);

    struct ifaddrs *all;
    CHECK(!getifaddrs(&all));
    for (int i = 0; i < 2; ++i) {
        struct ifreq req = {0};
        char name[IF_NAMESIZE];
        const char *iface = names[i];
        strcpy(req.ifr_name, iface);
        CHECK(if_indextoname(i+1, name) && !strcmp(name, iface));
        CHECK(if_nametoindex(iface) == (unsigned)i+1);
        CHECK(!ioctl(fd, SIOCGIFFLAGS, &req));
        unsigned flags = (unsigned short)req.ifr_flags;
        CHECK(!ioctl(fd, SIOCGIFMTU, &req));
        int mtu = req.ifr_mtu;
        req.ifr_qlen = -1;
        CHECK(!ioctl(fd, SIOCGIFTXQLEN, &req) && req.ifr_qlen == 0);
        CHECK(!ioctl(fd, SIOCGIFADDR, &req));
        uint32_t address = ip(&req.ifr_addr);
        CHECK(address == (i ? 0x0a00020fu : 0x7f000001u));
        CHECK(!ioctl(fd, SIOCGIFNETMASK, &req));
        uint32_t netmask = ip(&req.ifr_netmask);
        CHECK(netmask == (i ? 0xffffff00u : 0xff000000u));
        CHECK(!ioctl(fd, SIOCGIFHWADDR, &req));
        const unsigned char *mac = (void *)req.ifr_hwaddr.sa_data;
        int links = 0, addresses = 0;
        for (struct ifaddrs *a = all; a; a = a->ifa_next) {
            if (strcmp(a->ifa_name, iface))
                continue;
            CHECK(a->ifa_addr && (a->ifa_flags & 0xffffu) == flags);
            if (a->ifa_addr->sa_family == AF_PACKET) {
                const struct sockaddr_ll *ll = (void *)a->ifa_addr;
                CHECK(ll->sll_ifindex == i+1 && ll->sll_hatype == req.ifr_hwaddr.sa_family);
                CHECK(ll->sll_halen == 6 && !memcmp(ll->sll_addr, mac, 6));
                ++links;
            } else if (a->ifa_addr->sa_family == AF_INET) {
                CHECK(ip(a->ifa_addr) == address && ip(a->ifa_netmask) == netmask);
                ++addresses;
            }
        }
        CHECK(links == 1 && addresses == 1);
        printf("musl %d %s mtu %d mac %02x:%02x:%02x:%02x:%02x:%02x\n",
               i+1, iface, mtu, mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
    }
    freeifaddrs(all);
}

// The Alpine musl probe sysroot omits Linux kernel headers.
struct nladdr { uint16_t family, pad; uint32_t pid, groups; };
struct header { uint32_t len; uint16_t type, flags; uint32_t seq, pid; };
struct route {
    struct header h;
    uint8_t family, prefix, src, tos, table, proto, scope, type;
    uint32_t flags;
    uint16_t dst_len, dst_type;
    uint32_t dst;
    uint16_t oif_len, oif_type;
    uint32_t oif;
};
_Static_assert(sizeof(struct nladdr) == 12 && sizeof(struct route) == 44, "Linux routing ABI");

static void denied(void)
{
    int nl = socket(AF_NETLINK, SOCK_RAW | SOCK_CLOEXEC, 0);
    CHECK(nl >= 0);
    struct nladdr kernel = {.family = AF_NETLINK}, sender = {0};
    struct route r = {
        .h = {sizeof(r), 24, 0x605, 0x10203040, 0}, // RTM_NEWROUTE, REQUEST|ACK|CREATE|EXCL
        .family = AF_INET, .prefix = 24, .table = 254, .proto = 4, .scope = 253, .type = 1,
        .dst_len = 8, .dst_type = 1, .dst = htonl(0xc0000200u),
        .oif_len = 8, .oif_type = 4, .oif = 2,
    };
    CHECK(sendto(nl, &r, sizeof(r), 0, (void *)&kernel, sizeof(kernel)) == sizeof(r));
    struct { struct header h; int32_t error; struct header request; char rest[256]; } response;
    socklen_t size = sizeof(sender);
    ssize_t n = recvfrom(nl, &response, sizeof(response), MSG_DONTWAIT, (void *)&sender, &size);
    CHECK(n >= 36 && size == sizeof(sender) && sender.family == AF_NETLINK && !sender.pid && !sender.groups);
    CHECK(response.h.type == 2 && response.h.seq == r.h.seq && response.h.len >= 36 && response.h.len <= n);
    CHECK(response.error == -EPERM || response.error == -EOPNOTSUPP);
    CHECK(!memcmp(&response.request, &r.h, sizeof(r.h)) && !close(nl));
    puts("RTM_NEWROUTE rejected");
}

int main(int argc, char **argv)
{
    CHECK(argc == 2);
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    CHECK(fd >= 0);
    if (!strcmp(argv[1], "check")) {
        interfaces(fd);
        denied();
    } else {
        int remove = !strcmp(argv[1], "remove");
        CHECK(remove || !strcmp(argv[1], "restore"));
        struct rtentry entry = {.rt_flags = RTF_UP | RTF_GATEWAY};
        struct sockaddr_in gateway = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(0x0a000202)};
        entry.rt_dst.sa_family = entry.rt_genmask.sa_family = AF_INET;
        memcpy(&entry.rt_gateway, &gateway, sizeof(gateway));
        CHECK(!ioctl(fd, remove ? SIOCDELRT : SIOCADDRT, &entry));
        puts(remove ? "default removed" : "default restored");
    }
    CHECK(!close(fd));
    return 0;
}
