// Verify notification of a connected AF_UNIX reader under musl.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
static volatile sig_atomic_t notifications;
static void handler(int sig) {
    if (sig == SIGIO) notifications++;
}

int main(void) {
    int pair[2], active=1, disabled=0;
    CHECK(signal(SIGIO,handler)!=SIG_ERR);
    CHECK(socketpair(AF_UNIX,SOCK_STREAM,0,pair)==0);
    int left=pair[0], right=pair[1], copy=dup(right);
    CHECK(copy>=0);
    CHECK(ioctl(right,FIOASYNC,(void *)1)==-1 && errno==EFAULT);
    CHECK(ioctl(right,FIOASYNC,&active)==0);
    CHECK(fcntl(right,F_SETOWN,-1)==-1 && errno==EOPNOTSUPP);
    CHECK(fcntl(right,F_SETOWN,getpid())==0 && fcntl(copy,F_GETOWN)==getpid());
    CHECK((fcntl(copy,F_GETFL)&O_ASYNC)!=0 && close(right)==0);
    CHECK(send(left,"a",1,0)==1 && notifications==1);
    char b;
    CHECK(read(copy,&b,1)==1 && b=='a');
    CHECK(ioctl(copy,FIOASYNC,&disabled)==0 && write(left,"b",1)==1);
    CHECK(read(copy,&b,1)==1 && b=='b' && notifications==1);
    CHECK(fcntl(copy,F_SETFL,O_ASYNC)==0);
    pid_t pid=fork();
    CHECK(pid>=0);
    if (!pid) {
        CHECK(close(copy)==0 && write(left,"c",1)==1);
        return 0;
    }
    int status;
    CHECK(waitpid(pid,&status,0)==pid && status==0);
    CHECK(read(copy,&b,1)==1 && b=='c' && notifications==2);
    CHECK(fcntl(copy,F_SETOWN,0)==0 && close(left)==0 && notifications==2);
    CHECK(close(copy)==0);
    puts("Unix stream SIGIO passed");
    return 0;
}
