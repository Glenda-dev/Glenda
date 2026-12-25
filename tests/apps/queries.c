// Check version negotiation, ABI lengths, privilege changes and task lookup.
#define _GNU_SOURCE
#include <errno.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
#define FAILS(c,e) CHECK((c)==-1 && errno==(e))

int main(void) {
    uint32_t h[2]={1, 0}, d[7];
    CHECK(syscall(SYS_capget,h,NULL)==0 && h[0]==0x20080522);
    h[0]=1;
    FAILS(syscall(SYS_capget,h,d),EINVAL);
    CHECK(h[0]==0x20080522);
    FAILS(syscall(SYS_capget,NULL,d),EFAULT);
    FAILS(syscall(SYS_capget,h,(void *)1),EFAULT);
    memset(d,0xff,sizeof(d));
    h[0]=0x19980330;
    CHECK(syscall(SYS_capget,h,d)==0 && d[3]==UINT32_MAX);
    uint32_t caps=d[0];
    CHECK((caps & (1u<<18)) && d[1]==caps && d[2]==0);
    for (int i=0;i<2;i++) {
        h[0]=i?0x20080522:0x20071026;
        h[1]=getpid();
        CHECK(syscall(SYS_capget,h,d)==0 && d[0]==caps && d[1]==caps);
        CHECK(!(d[2]|d[3]|d[4]|d[5]) && d[6]==UINT32_MAX);
    }
    h[1]=UINT32_MAX;
    FAILS(syscall(SYS_capget,h,d),EINVAL);
    h[1]=INT32_MAX;
    FAILS(syscall(SYS_capget,h,d),ESRCH);
    int param[2]={-1,15};
    CHECK(syscall(SYS_sched_getparam,0,param)==0 && param[0]==0 && param[1]==15);
    FAILS(syscall(SYS_sched_getparam,-1,param),EINVAL);
    FAILS(syscall(SYS_sched_getparam,0,NULL),EINVAL);
    FAILS(syscall(SYS_sched_getparam,INT32_MAX,param),ESRCH);
    FAILS(syscall(SYS_sched_getparam,0,(void *)1),EFAULT);
    pid_t child=fork();
    CHECK(child>=0);
    if (!child) {
        h[1]=0;
        CHECK(syscall(SYS_capget,h,d)==0 && d[0]==caps);
        CHECK(setuid(1234)==0);
        CHECK(syscall(SYS_capget,h,d)==0 && !(d[0]|d[1]|d[2]|d[3]|d[4]|d[5]));
        h[1]=getppid();
        FAILS(syscall(SYS_capget,h,d),ESRCH);
        FAILS(syscall(SYS_sched_getparam,h[1],param),ESRCH);
        return 0;
    }
    int status;
    CHECK(waitpid(child,&status,0)==child && status==0);
    h[1]=child;
    FAILS(syscall(SYS_capget,h,d),ESRCH);
    puts("capget sched_getparam passed");
    return 0;
}
