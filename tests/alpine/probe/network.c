#define _GNU_SOURCE
#include "probe.h"
#include <arpa/inet.h>
#include <net/if.h>
#include <netdb.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#define SERVICE 0xc6336435u
#define GATEWAY 0x0a000202u
#define ADDRESS 0x0a00020fu

static int open_socket(int type) {
  int fd;
  EXPECT("socket", (fd = socket(AF_INET, type, 0)) >= 0);
  return fd;
}

static struct sockaddr_in local_address(int fd) {
  struct sockaddr_in addr = {0};
  socklen_t size = sizeof addr;
  EXPECT("getsockname", getsockname(fd, (struct sockaddr *)&addr, &size) == 0);
  EXPECT("local-address",
         size == sizeof addr && addr.sin_family == AF_INET && addr.sin_port);
  return addr;
}

static struct sockaddr_in loopback(int fd) {
  struct sockaddr_in addr = {.sin_family = AF_INET,
                             .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
  EXPECT("bind-loopback", bind(fd, (struct sockaddr *)&addr, sizeof addr) == 0);
  return local_address(fd);
}

static void stream(void) {
  int server = open_socket(SOCK_STREAM);
  struct sockaddr_in addr = loopback(server);
  EXPECT("listen", listen(server, 2) == 0);
  int client = open_socket(SOCK_STREAM);
  EXPECT("tcp-connect",
         connect(client, (struct sockaddr *)&addr, sizeof addr) == 0);
  int peer;
  EXPECT("accept", (peer = accept(server, NULL, NULL)) >= 0);
  char buf[16];
  EXPECT("tcp-send", send(client, "first", 5, 0) == 5);
  EXPECT("tcp-short", recv(peer, buf, 2, 0) == 2 && !memcmp(buf, "fi", 2));
  EXPECT("tcp-tail",
         recv(peer, buf, sizeof buf, 0) == 3 && !memcmp(buf, "rst", 3));
  EXPECT("tcp-reply", send(peer, "back", 4, 0) == 4);
  EXPECT("tcp-receive",
         recv(client, buf, sizeof buf, 0) == 4 && !memcmp(buf, "back", 4));
  EXPECT("shutdown", shutdown(client, SHUT_WR) == 0);
  EXPECT("tcp-eof", recv(peer, buf, sizeof buf, 0) == 0);
  close_fd(peer);
  close_fd(client);
  close_fd(server);
  report("GLENDA:PROBE loopback=tcp duplex=1 eof=1\n");
}

static void datagram(void) {
  int receiver = open_socket(SOCK_DGRAM);
  struct sockaddr_in addr = loopback(receiver);
  int sender = open_socket(SOCK_DGRAM);
  EXPECT("udp-send", sendto(sender, "packet", 6, 0, (struct sockaddr *)&addr,
                            sizeof addr) == 6);
  struct sockaddr_in peer;
  socklen_t size = sizeof peer;
  char buf[16];
  EXPECT("udp-receive", recvfrom(receiver, buf, sizeof buf, 0,
                                 (struct sockaddr *)&peer, &size) == 6);
  EXPECT("udp-source", size == sizeof peer &&
                           peer.sin_addr.s_addr == htonl(INADDR_LOOPBACK) &&
                           peer.sin_port && !memcmp(buf, "packet", 6));
  EXPECT("udp-reply", sendto(receiver, "reply", 5, 0, (struct sockaddr *)&peer,
                             sizeof peer) == 5);
  EXPECT("udp-return",
         recv(sender, buf, sizeof buf, 0) == 5 && !memcmp(buf, "reply", 5));
  close_fd(receiver);
  close_fd(sender);
  report("GLENDA:PROBE loopback=udp duplex=1\n");
}

void test_network(void) {
  int fd = open_socket(SOCK_DGRAM);
  struct ifreq ifr = {.ifr_name = "eth0"};
  EXPECT("eth0-address", ioctl(fd, SIOCGIFADDR, &ifr) == 0);
  struct sockaddr_in ip;
  memcpy(&ip, &ifr.ifr_addr, sizeof ip);
  EXPECT("eth0-ip", ntohl(ip.sin_addr.s_addr) == ADDRESS);
  EXPECT("eth0-mtu", ioctl(fd, SIOCGIFMTU, &ifr) == 0 && ifr.ifr_mtu >= 576);
  struct sockaddr_in gateway = {.sin_family = AF_INET,
                                .sin_addr.s_addr = htonl(GATEWAY),
                                .sin_port = htons(53)};
  EXPECT("udp-route",
         connect(fd, (struct sockaddr *)&gateway, sizeof gateway) == 0);
  struct sockaddr_in local = local_address(fd);
  EXPECT("source-ip", local.sin_addr.s_addr == ip.sin_addr.s_addr);
  char line[128];
  snprintf(line, sizeof line,
           "GLENDA:PROBE interface=eth0 address=10.0.2.15 mtu=%d "
           "gateway-route=10.0.2.2 source-port=%u\n",
           ifr.ifr_mtu, (unsigned)ntohs(local.sin_port));
  report(line);
  close_fd(fd);
  datagram();
  stream();
}

static uint64_t milliseconds(void) {
  struct timespec now;
  EXPECT("clock", clock_gettime(CLOCK_MONOTONIC, &now) == 0);
  return (uint64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static uint32_t resolve(const char *name, int expected) {
  const struct addrinfo hints = {.ai_family = AF_INET,
                                 .ai_socktype = SOCK_STREAM};
  struct addrinfo *answer = NULL;
  char line[192];
  uint64_t start = milliseconds();
  errno = 0;
  int code = getaddrinfo(name, NULL, &hints, &answer);
  int error = errno;
  uint64_t elapsed = milliseconds() - start;
  uint32_t address = 0;
  if (!code) {
    EXPECT("dns-answer", answer && answer->ai_addr &&
                             answer->ai_addrlen >= sizeof(struct sockaddr_in));
    address = ntohl(((struct sockaddr_in *)answer->ai_addr)->sin_addr.s_addr);
    freeaddrinfo(answer);
  }
  snprintf(
      line, sizeof line,
      "GLENDA:PROBE dns=%s result=%d address=%u.%u.%u.%u elapsed-ms=%llu\n",
      name, code, address >> 24, address >> 16 & 255, address >> 8 & 255,
      address & 255, (unsigned long long)elapsed);
  report(line);
  if (code != expected)
    fail(name, error);
  if (expected == EAI_AGAIN)
    EXPECT("dns-timeout", elapsed >= 1000 && elapsed < 15000);
  return address;
}

void test_dns(void) {
  EXPECT("dns-a", resolve("mirror.n1.test", 0) == SERVICE);
  EXPECT("dns-wrong", resolve("wrong.n1.test", 0) == SERVICE);
  resolve("missing.n1.test", EAI_NONAME);
  EXPECT("dns-fallback", resolve("fallback.n1.test", 0) == SERVICE);
  uint32_t cached = resolve("cache.n1.test", 0);
  EXPECT("dns-cache-hit",
         cached >> 8 == 0xc00002 && resolve("cache.n1.test", 0) == cached);
  struct timespec delay = {.tv_sec = 3};
  while (nanosleep(&delay, &delay) < 0)
    if (errno != EINTR)
      fail("dns-delay", errno);
  uint32_t next = resolve("cache.n1.test", 0);
  EXPECT("dns-cache-refresh", next >> 8 == 0xc00002 && next != cached);
  resolve("timeout.n1.test", EAI_AGAIN);
}
