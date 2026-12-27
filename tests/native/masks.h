// Observe temporary masks from the actual user handler and check restoration
// after both an interrupted and a completed mixed-vector wait.
#include <poll.h>
#include <sys/select.h>

static int control_fd;
static volatile sig_atomic_t observed;
extern void glenda_mask_inject(void);
extern int glenda_mask_state(void);

static void mask_handler(int sig) {
  sigset_t now;
  if (sig != SIGUSR2 || pthread_sigmask(SIG_SETMASK, NULL, &now) ||
      !sigismember(&now, SIGURG) || !sigismember(&now, SIGUSR2))
    observed = -1;
  else
    ++observed;
}

static void verify_restoration(void) {
  sigset_t now;
  CHECK(!pthread_sigmask(SIG_SETMASK, NULL, &now));
  CHECK(!sigismember(&now, SIGURG) && sigismember(&now, SIGUSR2));
}

static void exercise_masks(int control, int after) {
  sigset_t temporary, blocked;
  sigemptyset(&blocked);
  sigaddset(&blocked, SIGUSR2);
  if (!after) {
    control_fd = control;
    CHECK(!pthread_sigmask(SIG_BLOCK, &blocked, NULL));
  } else {
    CHECK(glenda_mask_state() == 3);
    NOTE("C8 temporary mask carried");
  }
  verify_restoration();
  CHECK(!pthread_sigmask(SIG_SETMASK, NULL, &temporary));
  sigdelset(&temporary, SIGUSR2);
  sigaddset(&temporary, SIGURG);
  int event = eventfd(0, EFD_NONBLOCK);
  CHECK(event >= 128 && control == control_fd && control > 0 && control < 128);
  struct timespec guard = {1, 0};
  struct pollfd vector[2] = {{control, POLLIN, 0}, {event, POLLIN, 0}};
  int calls = observed;
  CHECK(!pthread_kill(pthread_self(), SIGUSR2) && observed == calls);
  CHECK(ppoll(vector, 2, &guard, &temporary) == -1 && errno == EINTR);
  CHECK(observed == ++calls && !vector[0].revents && !vector[1].revents);
  verify_restoration();
  NOTE("C8 ppoll unblocked pending");

  fd_set read;
  FD_ZERO(&read);
  FD_SET(control, &read);
  FD_SET(event, &read);
  glenda_mask_inject();
  CHECK(pselect(event+1, &read, NULL, NULL, &guard, &temporary) == -1 &&
        errno == EINTR && observed == ++calls);
  verify_restoration();
  NOTE("C8 pselect interrupted after register");

  guard.tv_sec = 0;
  guard.tv_nsec = 2000000;
  CHECK(!ppoll(vector, 2, &guard, &temporary) && observed == calls);
  verify_restoration();
  CHECK(!eventfd_write(event, 1));
  FD_ZERO(&read);
  FD_SET(control, &read);
  FD_SET(event, &read);
  CHECK(pselect(event+1, &read, NULL, NULL, &guard, &temporary) == 1 &&
        FD_ISSET(event, &read) && !FD_ISSET(control, &read));
  verify_restoration();
  CHECK(!close(event));
  NOTE("C8 timeout ready restored");
}
