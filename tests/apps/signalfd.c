#define _GNU_SOURCE
#include <sys/signalfd.h>
#include <sys/prctl.h>
#include <sys/epoll.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <poll.h>
#include <signal.h>
#include <unistd.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
#define FAILS(c,e) CHECK((c)==-1 && errno==(e))

int main(void) {
    sigset_t mask;
    sigemptyset(&mask);
    sigaddset(&mask,SIGUSR1);
    sigaddset(&mask,SIGUSR2);
    sigaddset(&mask,SIGCHLD);
    CHECK(sigprocmask(SIG_BLOCK,&mask,NULL)==0);
    FAILS(syscall(SYS_signalfd4,-1,&mask,7,0),EINVAL);
    FAILS(signalfd(-1,&mask,1),EINVAL);
    FAILS(signalfd(0,&mask,0),EINVAL);
    int fd=signalfd(-1,&mask,SFD_CLOEXEC|SFD_NONBLOCK);
    CHECK(fd>=0 && fcntl(fd,F_GETFD)==FD_CLOEXEC);
    struct signalfd_siginfo si[2];
    FAILS(read(fd,si,127),EINVAL);
    FAILS(read(fd,si,128),EAGAIN);
    int ep=epoll_create1(EPOLL_CLOEXEC);
    struct epoll_event ev={.events=EPOLLIN|EPOLLET,.data.u64=77};
    CHECK(ep>=0 && !epoll_ctl(ep,EPOLL_CTL_ADD,fd,&ev));
    CHECK(kill(getpid(),SIGUSR1)==0 && kill(getpid(),SIGUSR2)==0);
    CHECK(epoll_wait(ep,&ev,1,0)==1 && ev.data.u64==77);
    CHECK(read(fd,si,sizeof(si))==256);
    CHECK(si[0].ssi_signo==SIGUSR1 && si[1].ssi_signo==SIGUSR2 && si[0].ssi_pid==(unsigned)getpid() && si[0].ssi_uid==getuid());
    int other=dup(fd);
    sigdelset(&mask,SIGUSR2);
    CHECK(signalfd(other,&mask,0)==other && !kill(getpid(),SIGUSR2));
    FAILS(read(fd,si,128),EAGAIN);
    sigaddset(&mask,SIGUSR2);
    CHECK(signalfd(other,&mask,0)==other);
    CHECK(epoll_wait(ep,&ev,1,1000)==1 && ev.events==EPOLLIN);
    sigdelset(&mask,SIGUSR2);
    CHECK(signalfd(other,&mask,0)==other);
    sigaddset(&mask,SIGUSR2);
    CHECK(signalfd(other,&mask,0)==other);
    CHECK(epoll_wait(ep,&ev,1,1000)==1 && ev.events==EPOLLIN);
    pid_t child=fork();
    CHECK(child>=0);
    if(!child) {
        FAILS(read(fd,si,128),EAGAIN);
        _exit(42);
    }
    CHECK(read(fd,si,128)==128 && si[0].ssi_signo==SIGUSR2);
    struct pollfd watch={.fd=fd,.events=POLLIN};
    CHECK(poll(&watch,1,1000)==1 && watch.revents==POLLIN);
    CHECK(read(fd,si,128)==128 && si[0].ssi_signo==SIGCHLD && si[0].ssi_pid==(unsigned)child && si[0].ssi_code==CLD_EXITED && si[0].ssi_status==42);
    int status;
    CHECK(waitpid(child,&status,0)==child && WIFEXITED(status) && WEXITSTATUS(status)==42);
    CHECK(!close(other) && !close(fd) && !close(ep));
    int sig=-1, ready[2], report[2];
    FAILS(prctl(PR_SET_PDEATHSIG,65),EINVAL);
    FAILS(prctl(PR_GET_PDEATHSIG,NULL),EFAULT);
    CHECK(!prctl(PR_SET_PDEATHSIG,SIGUSR1));
    CHECK(!prctl(PR_GET_PDEATHSIG,&sig) && sig==SIGUSR1);
    CHECK(!pipe(ready) && !pipe(report));
    child=fork();
    CHECK(child>=0);
    char ch;
    if(!child) {
        CHECK(!prctl(PR_GET_PDEATHSIG,&sig) && sig==0);
        pid_t grand=fork();
        CHECK(grand>=0);
        if(!grand) {
            close(ready[0]);
            CHECK(!prctl(PR_SET_PDEATHSIG,SIGUSR2));
            int death=signalfd(-1,&mask,SFD_CLOEXEC);
            CHECK(death>=0 && write(ready[1],"r",1)==1);
            watch.fd=death;
            CHECK(poll(&watch,1,3000)==1);
            CHECK(read(death,si,128)==128 && si[0].ssi_signo==SIGUSR2);
            CHECK(write(report[1],"y",1)==1);
            _exit(0);
        }
        close(ready[1]);
        CHECK(read(ready[0],&ch,1)==1 && ch=='r');
        CHECK(!prctl(PR_SET_PDEATHSIG,SIGUSR2));
        CHECK(!setuid(65534));
        CHECK(!prctl(PR_GET_PDEATHSIG,&sig) && sig==0);
        _exit(0);
    }
    close(ready[0]); close(ready[1]); close(report[1]);
    CHECK(waitpid(child,&status,0)==child && status==0);
    CHECK(read(report[0],&ch,1)==1 && ch=='y');
    CHECK(!prctl(PR_SET_PDEATHSIG,0));
    puts("signalfd passed");
    return 0;
}
