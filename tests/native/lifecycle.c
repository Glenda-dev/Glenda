// Separate native supervisor for signal and child-status tests. The regular
// HTTP image enters the master directly from the system startup script.
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <sys/wait.h>
#include <unistd.h>

static int input(void) {
  char ch;
  ssize_t n;
  do
    n = read(0, &ch, 1);
  while (n < 0 && errno == EINTR);
  return n == 1 ? (unsigned char)ch : -1;
}
int main(void) {
  pid_t child = fork();
  if (child < 0)
    return 71;
  if (!child) {
    char *args[] = {"/usr/sbin/nginx", 0};
    char *env[] = {"PATH=/bin:/usr/sbin:/usr/bin", "HOME=/", 0};
    execve(args[0], args, env);
    _exit(72);
  }
  dprintf(1, "Glenda supervisor master=%d\n", child);
  for (;;) {
    int ch = input();
    if (ch < 0)
      return 73;
    pid_t to = child;
    int sig;
    switch (ch) {
    case 'q':
      sig = SIGQUIT;
      break;
    case 't':
      sig = SIGTERM;
      break;
    case 'r':
      sig = SIGUSR1;
      break;
    case 'x':
      to = 0;
      while ((ch = input()) >= '0' && ch <= '9') {
        to = to * 10 + ch - '0';
        if (to > 64)
          return 74;
      }
      if (ch != '\n' || to <= child)
        return 74;
      sig = SIGKILL;
      break;
    default:
      continue;
    }
    if (kill(to, sig))
      return 75;
    dprintf(1, "Glenda supervisor sent=%d pid=%d\n", sig, to);
    if (sig == SIGQUIT || sig == SIGTERM)
      break;
  }
  int status;
  pid_t got;
  do
    got = waitpid(child, &status, 0);
  while (got < 0 && errno == EINTR);
  if (got != child)
    return 76;
  dprintf(1, "Glenda supervisor collected=%d status=%d\n", got, status);
  if (!WIFEXITED(status))
    return 77;
  return WEXITSTATUS(status);
}
