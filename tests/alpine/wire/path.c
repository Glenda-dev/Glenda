// A dynamically linked guest test. BusyBox changes the default route.
// Test destinations come exclusively from the guest's musl resolver.
#define _POSIX_C_SOURCE 200809L
#include <arpa/inet.h>
#include <errno.h>
#include <netdb.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static long long millis(void) {
  struct timespec ts;
  if (clock_gettime(CLOCK_MONOTONIC, &ts) < 0)
    return -1;
  return (long long)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

static char resolved[INET_ADDRSTRLEN];

int main(int argc, char **argv) {
  if (argc != 2)
    return 2;
  int timeout = !strcmp(argv[1], "timeout");
  if (!timeout && strcmp(argv[1], "unreachable"))
    return 2;
  struct addrinfo hints = {.ai_family = AF_INET, .ai_socktype = SOCK_STREAM};
  struct addrinfo *answer = NULL;
  const char *host = "cdn.alpinelinux.org";
  int error = getaddrinfo(host, "443", &hints, &answer);
  if (error) {
    fprintf(stderr, "musl: %s\n", gai_strerror(error));
    return 3;
  }
  struct sockaddr_in target;
  memcpy(&target, answer->ai_addr, sizeof target);
  freeaddrinfo(answer);
  if (!inet_ntop(AF_INET, &target.sin_addr, resolved, sizeof resolved))
    return 3;
  int fd = socket(AF_INET, SOCK_STREAM, 0);
  struct sockaddr_in source = {.sin_family = AF_INET,
                               .sin_port = htons(timeout ? 48001 : 48000)};
  if (fd < 0 || bind(fd, (void *)&source, sizeof source) < 0) {
    perror("bind");
    return 4;
  }
  long long start = millis();
  int result = connect(fd, (void *)&target, sizeof target);
  error = errno;
  long long elapsed = millis() - start;
  close(fd);
  printf("wire getaddrinfo=%s peer=%s port=%u source=%u connect=%d errno=%d "
         "elapsed_ms=%lld\n",
         host, resolved, ntohs(target.sin_port),
         ntohs(source.sin_port), result, error, elapsed);
  if (result != -1 || error != (timeout ? ETIMEDOUT : ENETUNREACH))
    return 5;
  if (start < 0 || elapsed < 0 || (timeout && elapsed < 29000))
    return 6;
  return 0;
}
