// Exercise SysV and shared anonymous pages without any database or network.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <pthread.h>
#include <time.h>
#include <sys/syscall.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/shm.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
#define FAILS(c,e) CHECK((c)==-1 && errno==(e))
#define DENIED(c,e) CHECK((c)==(void *)-1 && errno==(e))
static int waited(pid_t child) {
    int status;
    return child>0 && waitpid(child,&status,0)==child && WIFEXITED(status) && WEXITSTATUS(status)==0;
}

// Raw calls keep the operation, PRIVATE flag and bitset explicit on all ABIs.
static int futex(int *p, int op, int val, long timeout, int *q, unsigned mask) {
    return syscall(SYS_futex,p,op,val,timeout,q,mask);
}
static int shared_wait(int *p, int *alias, int requeue) {
    int ready[2];
    CHECK(!pipe(ready));
    pid_t child=fork();
    CHECK(child>=0);
    if (!child) {
        struct timespec deadline;
        CHECK(!clock_gettime(CLOCK_MONOTONIC,&deadline));
        deadline.tv_sec+=4;
        close(ready[0]);
        CHECK(write(ready[1],"w",1)==1);
        CHECK(!futex(p,9,0,(long)&deadline,NULL,4));
        _exit(0);
    }
    char ch;
    close(ready[1]);
    CHECK(read(ready[0],&ch,1)==1 && ch=='w');
    close(ready[0]);
    usleep(30000);
    CHECK(futex(p,129,1,0,NULL,0)==0); // FUTEX_PRIVATE_FLAG
    CHECK(futex(alias+1,1,1,0,NULL,0)==0); // wrong word
    CHECK(futex(alias,10,1,0,NULL,2)==0); // wrong bitset
    if (requeue) {
        CHECK(futex(alias,3,0,1,alias+1,0)==1);
        CHECK(futex(alias,1,1,0,NULL,0)==0);
        alias++;
    }
    CHECK(futex(alias,10,1,0,NULL,4)==1);
    CHECK(waited(child));
    return 0;
}
static int *mapped;
static volatile sig_atomic_t cancelled=-1;
static void interrupt(int sig) {
    (void)sig;
    // First syscall after cancellation. The interrupted wait used offset
    // zero and must no longer match a wake on the same page.
    cancelled=futex(mapped,1,1,0,NULL,0);
}
static int interrupt_probe(void) {
    struct sigaction action={.sa_handler=interrupt};
    sigemptyset(&action.sa_mask);
    CHECK(!sigaction(SIGUSR1,&action,NULL));
    for(int attempt=0;attempt<3;attempt++) {
        pid_t parent=getpid(), child=fork();
        CHECK(child>=0);
        if (!child) {
            usleep(30000);
            _exit(kill(parent,SIGUSR1)!=0);
        }
        cancelled=-1;
        struct timespec timeout={.tv_sec=2};
        FAILS(futex(mapped,0,0,(long)&timeout,NULL,0),EINTR);
        CHECK(cancelled==0);
        CHECK(waited(child));
    }
    puts("cancelled futex passed");
    return 0;
}
static int notified[2];
static void *expire(void *ignored) {
    (void)ignored;
    struct timespec timeout={.tv_nsec=300000000};
    if(write(notified[1],"r",1)!=1) return NULL;
    int ret=futex(mapped,0,0,(long)&timeout,NULL,0);
    return ret==-1 && errno==ETIMEDOUT ? (void *)1 : NULL;
}
static int futex_probe(void) {
    int id=shmget(IPC_PRIVATE,4096,0600);
    CHECK(id>=0);
    int *p=shmat(id,NULL,0), *alias=shmat(id,NULL,0);
    CHECK(p!=(void *)-1 && alias!=(void *)-1 && p!=alias);
    FAILS(futex(p,0,1,0,NULL,0),EAGAIN);
    FAILS(futex((int *)((char *)p+1),1,1,0,NULL,0),EINVAL);
    FAILS(futex(p,10,1,0,NULL,0),EINVAL);
    CHECK(!shared_wait(p,alias,0));
    CHECK(!shared_wait(p,alias,1));
    CHECK(!shmctl(id,IPC_RMID,NULL) && !shmdt(p) && !shmdt(alias));
    FAILS(futex(alias,1,1,0,NULL,0),EFAULT);
    mapped=mmap(NULL,4096,PROT_READ|PROT_WRITE,MAP_SHARED|MAP_ANONYMOUS,-1,0);
    CHECK(mapped!=MAP_FAILED && !shared_wait(mapped,mapped,0));
    CHECK(!interrupt_probe());
    pthread_t thread;
    CHECK(!pipe(notified) && !pthread_create(&thread,NULL,expire,NULL));
    char ch;
    CHECK(read(notified[0],&ch,1)==1 && ch=='r');
    usleep(30000);
    CHECK(!munmap(mapped,4096));
    CHECK(mmap(mapped,4096,PROT_READ|PROT_WRITE,MAP_SHARED|MAP_ANONYMOUS|MAP_FIXED,-1,0)==mapped);
    CHECK(futex(mapped,1,1,0,NULL,0)==0);
    void *expired=NULL;
    CHECK(!pthread_join(thread,&expired) && expired==(void *)1);
    CHECK(!munmap(mapped,4096));
    close(notified[0]); close(notified[1]);
    puts("shared futex passed");
    return 0;
}

int main(int argc, char **argv) {
    const size_t bytes=8193;
    struct shmid_ds info;
    if(argc==2) {
        CHECK(!shmctl(atoi(argv[1]),IPC_STAT,&info) && info.shm_nattch==1);
        return 0;
    }
    CHECK(!futex_probe());
    key_t key=0x4277;
    FAILS(shmget(key,1024,0),ENOENT);
    FAILS(shmget(IPC_PRIVATE,0,0600),EINVAL);
    FAILS(shmget(IPC_PRIVATE,(8<<20)+1,0600),EINVAL);
    int id=shmget(key,bytes,IPC_CREAT|IPC_EXCL|0600);
    CHECK(id>=0 && shmget(key,0,0)==id);
    FAILS(shmget(key,bytes,IPC_CREAT|IPC_EXCL|0600),EEXIST);
    FAILS(shmget(key,bytes+1,0),EINVAL);
    DENIED(shmat(id,(void *)1,0),EINVAL);
    DENIED(shmat(id,(void *)(1UL<<38),0),EINVAL);
    char *a=shmat(id,NULL,0);
    CHECK(a!=(void *)-1 && !a[0] && !a[bytes-1]);
    DENIED(shmat(id,a,0),EINVAL);
    a[0]=7; a[bytes-1]=9;
    CHECK(!shmctl(id,IPC_STAT,&info) && info.shm_segsz==bytes && info.shm_nattch==1 &&
          info.shm_cpid==getpid() && info.shm_lpid==getpid() && info.shm_perm.mode==0600);
    FAILS(shmdt(a+4096),EINVAL);
    FAILS(munmap(a+4096,4096),EINVAL);
    DENIED(mmap(a,4096,PROT_READ,MAP_FIXED|MAP_ANONYMOUS|MAP_PRIVATE,-1,0),EINVAL);
    DENIED(mremap(a,12288,16384,MREMAP_MAYMOVE),ENOTSUP);
    FAILS(mprotect(a,4096,PROT_EXEC|PROT_READ),EACCES);
    CHECK(!shmdt(a));
    CHECK(!shmctl(id,IPC_STAT,&info) && info.shm_nattch==0);
    a=shmat(id,NULL,0);
    CHECK(a!=(void *)-1 && a[0]==7 && a[bytes-1]==9);
    char *r=shmat(id,NULL,SHM_RDONLY);
    CHECK(r!=(void *)-1 && r[0]==7 && r[bytes-1]==9);
    FAILS(mprotect(r,4096,PROT_READ|PROT_WRITE),EACCES);
    CHECK(!shmdt(r));
    char *z=mmap(NULL,8192,PROT_READ|PROT_WRITE,MAP_SHARED|MAP_ANONYMOUS,-1,0);
    CHECK(z!=MAP_FAILED);
    z[0]=31;
    DENIED(mremap(z,8192,16384,MREMAP_MAYMOVE),ENOTSUP);
    pid_t child=fork();
    if(child==0){
        CHECK(!shmctl(id,IPC_STAT,&info) && info.shm_nattch==2);
        CHECK(z[0]==31 && a[bytes-1]==9);
        z[4096]=11;
        a[bytes-1]=21;
        char num[24];
        snprintf(num,sizeof(num),"%d",id);
        execl("/shm","shm",num,NULL);
        return 1;
    }
    CHECK(waited(child) && z[4096]==11 && a[bytes-1]==21);
    CHECK(!munmap(z,8192));
    child=fork();
    if(child==0) {
        CHECK(!setgid(65534) && !setuid(65534));
        FAILS(shmget(key,1,0400),EACCES);
        DENIED(shmat(id,NULL,0),EACCES);
        FAILS(shmctl(id,IPC_STAT,&info),EACCES);
        FAILS(shmctl(id,IPC_RMID,NULL),EPERM);
        _exit(0);
    }
    CHECK(waited(child) && !shmctl(id,IPC_STAT,&info) && info.shm_nattch==1);
    CHECK(!shmctl(id,IPC_RMID,NULL));
    FAILS(shmget(key,1,0),ENOENT);
    CHECK(!shmctl(id,IPC_STAT,&info) && (info.shm_perm.mode&01000));
    int newer=shmget(key,bytes,IPC_CREAT|IPC_EXCL|0600);
    CHECK(newer>=0 && newer!=id && a[bytes-1]==21);
    r=shmat(newer,NULL,0);
    CHECK(r!=(void *)-1 && r[bytes-1]==0);
    CHECK(!shmctl(newer,IPC_RMID,NULL) && !munmap(r,bytes) && !shmdt(a));
    FAILS(shmctl(id,IPC_STAT,&info),EINVAL);
    FAILS(shmctl(newer,IPC_STAT,&info),EINVAL);
    int ids[32];
    for(int i=0;i<32;i++)CHECK((ids[i]=shmget(IPC_PRIVATE,1,0600))>=0);
    FAILS(shmget(IPC_PRIVATE,1,0600),ENOSPC);
    for(int i=0;i<32;i++)CHECK(!shmctl(ids[i],IPC_RMID,NULL));
    newer=shmget(IPC_PRIVATE,8192,0600);
    CHECK(newer>=0 && newer!=id);
    char *many[32];
    for(int i=0;i<32;i++)CHECK((many[i]=shmat(newer,NULL,0))!=(void *)-1);
    DENIED(shmat(newer,NULL,0),ENOMEM);
    CHECK(!shmdt(many[1]));
    many[1]=shmat(newer,NULL,0);
    CHECK(many[1]!=(void *)-1 && !shmctl(newer,IPC_RMID,NULL));
    for(int i=0;i<32;i++)CHECK(!shmdt(many[i]));
    FAILS(shmctl(newer,IPC_STAT,&info),EINVAL);
    id=shmget(IPC_PRIVATE,8<<20,0600);
    CHECK(id>=0);
    a=shmat(id,NULL,0);
    CHECK(a!=(void *)-1 && a[0]==0 && a[(8<<20)-1]==0);
    a[(8<<20)-1]=5;
    CHECK(!shmdt(a));
    a=shmat(id,NULL,0);
    CHECK(a!=(void *)-1 && a[(8<<20)-1]==5);
    CHECK(!shmctl(id,IPC_RMID,NULL) && !shmdt(a));
    puts("shm passed");
    return 0;
}
