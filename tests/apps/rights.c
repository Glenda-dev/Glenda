// Verify stream ordering, open-description ownership and ancillary cleanup.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
#define FAILS(c, err) CHECK((c) == -1 && errno == (err))

static int send_one(int sock, int fd, char byte)
{
    struct iovec iov = {&byte,1};
    union { struct cmsghdr align; char c[CMSG_SPACE(sizeof(int))]; } control = {0};
    struct msghdr msg = {.msg_iov=&iov,.msg_iovlen=1,.msg_control=control.c,.msg_controllen=sizeof(control)};
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    c->cmsg_len = CMSG_LEN(sizeof(fd));
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    memcpy(CMSG_DATA(c), &fd, sizeof(fd));
    return sendmsg(sock, &msg, MSG_NOSIGNAL);
}

static int receive(int sock, char byte, int flags)
{
    char data[8];
    struct iovec iov = {data,sizeof(data)};
    union { struct cmsghdr align; char c[CMSG_SPACE(sizeof(int))]; } control = {0};
    struct msghdr msg = {.msg_iov=&iov,.msg_iovlen=1,.msg_control=control.c,.msg_controllen=sizeof(control)};
    if (recvmsg(sock,&msg,flags)!=1 || data[0]!=byte || msg.msg_flags&MSG_CTRUNC) return -1;
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    if (!c || c->cmsg_type!=SCM_RIGHTS || c->cmsg_level!=SOL_SOCKET || c->cmsg_len!=CMSG_LEN(sizeof(int))) return -1;
    int fd;
    memcpy(&fd,CMSG_DATA(c),sizeof(fd));
    return fd;
}

int main(void)
{
    int pair[2], pipefd[2];
    CHECK(socketpair(AF_UNIX,SOCK_STREAM,0,pair)==0 && pipe(pipefd)==0);
    FAILS(send_one(pair[0],-1,'x'),EBADF);
    FAILS(send_one(pair[0],pair[1],'x'),EOPNOTSUPP);
    CHECK(write(pair[0],"prefix",6)==6);
    CHECK(send_one(pair[0],pipefd[1],'a')==1);
    CHECK(send_one(pair[0],pipefd[1],'b')==1);
    CHECK(close(pipefd[1])==0);
    char buf[16];
    CHECK(read(pair[1],buf,6)==6 && !memcmp(buf,"prefix",6));
    int one=receive(pair[1],'a',MSG_PEEK|MSG_CMSG_CLOEXEC);
    CHECK(one>=0 && fcntl(one,F_GETFD)==FD_CLOEXEC);
    int two=receive(pair[1],'a',0);
    CHECK(two>=0 && two!=one && fcntl(two,F_GETFD)==0);
    CHECK(write(one,"x",1)==1 && write(two,"y",1)==1);
    CHECK(close(one)==0 && close(two)==0);
    struct iovec iov = {buf,sizeof(buf)};
    struct msghdr msg = {.msg_iov=&iov,.msg_iovlen=1};
    CHECK(recvmsg(pair[1],&msg,0)==1 && buf[0]=='b' && (msg.msg_flags&MSG_CTRUNC));
    CHECK(read(pipefd[0],buf,2)==2 && !memcmp(buf,"xy",2));
    CHECK(read(pipefd[0],buf,1)==0 && close(pipefd[0])==0);

    int file=open("/rights",O_RDONLY);
    CHECK(file>=0 && read(file,buf,1)==1);
    pid_t pid=fork();
    CHECK(pid>=0);
    if (!pid) {
        CHECK(close(file)==0 && close(pair[0])==0);
        int fd=receive(pair[1],'f',0);
        CHECK(fd>=0 && read(fd,buf,2)==2 && close(fd)==0);
        return 31;
    }
    CHECK(send_one(pair[0],file,'f')==1);
    int status;
    CHECK(waitpid(pid,&status,0)==pid && WIFEXITED(status) && WEXITSTATUS(status)==31);
    CHECK(lseek(file,0,SEEK_CUR)==3 && close(file)==0);

    for (int test=0;test<4;test++) {
        CHECK(pipe2(pipefd,O_NONBLOCK)==0);
        CHECK(send_one(pair[0],pipefd[1],'c')==1);
        CHECK(close(pipefd[1])==0);
        if (!test) {
            CHECK(read(pair[1],buf,1)==1 && *buf=='c');
        } else if (test==1) {
            msg.msg_control=(void *)1;
            msg.msg_controllen=CMSG_SPACE(sizeof(int));
            FAILS(recvmsg(pair[1],&msg,0),EFAULT);
        } else {
            if (test==2) CHECK(shutdown(pair[1],SHUT_RD)==0);
            CHECK(close(pair[1])==0 && close(pair[0])==0);
            if (test==2) CHECK(socketpair(AF_UNIX,SOCK_STREAM,0,pair)==0);
        }
        CHECK(read(pipefd[0],buf,1)==0 && close(pipefd[0])==0);
    }
    puts("SCM_RIGHTS stream peek cleanup passed");
    return 0;
}
