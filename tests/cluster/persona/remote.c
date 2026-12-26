// One freestanding Linux LP64 process. No branch knows its physical node.
// The entire writable worker working set, including TLS and child stack,
// lies in the MAP_SHARED object. No private libc state is replicated.
#include <stdatomic.h>
#include <stdint.h>

#define BASE 0x2000000ul
#define SIZE (2ul << 20)
struct state {
    atomic_uint turn, heap, total, tid, ready, done, first, second;
    unsigned fd, socket;
    char input[4];
};
#define PROCESS_WORD ((atomic_uint *)0x3000000ul)
#define S ((struct state *)BASE)

#include "remote.h"
#define say(msg) sys(64,1,(long)(msg),sizeof(msg)-1,0,0,0)
__attribute__((noreturn)) static void stop(long n){
    sys(93,n,0,0,0,0,0);
    __builtin_unreachable();
}
#define check(c) do { if(!(c)){stop(__LINE__);} }while(0)
static void rendezvous(unsigned parity){
    // No syscall in either loop. Each participant must advance the
    // other's spin loop before either can reach another trap.
    for(unsigned i=parity;i<2048;i+=2){
        while(atomic_load(&S->turn)!=i){}
        unsigned off=atomic_fetch_add(&S->heap,4);
        unsigned *obj=(unsigned *)(BASE+4096+off);
        *obj=i+1;
        if(i && obj[-1]!=i) __builtin_trap();
        atomic_fetch_add(&S->total,*obj);
        atomic_store(&S->turn,i+1);
    }
}
static long futex(atomic_uint *addr,unsigned op){
    return sys(98,(long)addr,op,1,0,0,0);
}
static void wake(atomic_uint *addr,unsigned op){
    for(;;){
        long n=futex(addr,op);
        if(n==1)return;
        check(n==0);
        sys(124,0,0,0,0,0,0);
    }
}
__attribute__((noreturn)) void child(void){
    check((long)tls()==BASE+0x10000);
    *tls()=0xb2;
    rendezvous(1);
    long tid=sys(178,0,0,0,0,0,0);
    check(tid==atomic_load(&S->tid));
    check(sys(172,0,0,0,0,0,0)==1);
    check(sys(63,S->fd,(long)&S->input[1],1,0,0,0)==1);
    check(S->input[1]=='F');
    check(sys(207,S->socket,(long)&S->input[2],1,0,0,0)==1);
    check(S->input[2]=='T');
    check(sys(206,S->socket,(long)&S->input[1],1,0,0,0)==1);
    wake(PROCESS_WORD,1);
    atomic_store(&S->ready,1);
    check(futex(&S->first,128)==0);
    wake(&S->second,1);
    check(*tls()==0xb2);
    atomic_store(&S->done,1);
    stop(0);
}

#if defined(__x86_64__)
__attribute__((force_align_arg_pointer))
#endif
__attribute__((noreturn)) void _start(void){
    // A different process waits on an ordinary shared-anonymous page.
    // Its sibling is created later, so the approved application grant
    // never appears in the fork child's page tables.
    check(sys(222,(long)PROCESS_WORD,4096,3,0x21,-1,0)==(long)PROCESS_WORD);
    atomic_store(PROCESS_WORD,1);
    long pid=sys(220,17,0,0,0,0,0);
    check(pid>=0);
    if(!pid){
        check(futex(PROCESS_WORD,0)==0);
        atomic_store(PROCESS_WORD,2);
        stop(0);
    }
    long fd=sys(56,-100,(long)"/grant",2,0,0,0);
    check(fd>=0);
    check(sys(222,BASE,SIZE,3,1,fd,0)==BASE);
    S->fd=fd;
    unsigned char sa[16]={2,0,0x43,0x21,127,0,0,1};
    long server=sys(198,2,1,0,0,0,0);
    check(server>=0);
    check(sys(200,server,(long)sa,sizeof sa,0,0,0)==0);
    check(sys(201,server,2,0,0,0,0)==0);
    S->socket=sys(198,2,1,0,0,0,0);
    check(sys(203,S->socket,(long)sa,sizeof sa,0,0,0)==0);
    long peer=sys(202,server,0,0,0,0,0);
    check(peer>=0);
    check(sys(206,peer,(long)"T",1,0,0,0)==1);
    check(set_tls()==0);
    *tls()=0xa1;
    check(sys(63,fd,(long)&S->input[0],1,0,0,0)==1);
    check(S->input[0]=='G');
    atomic_store(&S->first,1);
    atomic_store(&S->second,1);
    long tid=spawn(0x390f00,BASE+SIZE,(long)&S->tid,BASE+0x10000,(long)&S->tid);
    check(tid>1);
    rendezvous(0);
    while(!atomic_load(&S->ready)){sys(124,0,0,0,0,0,0);}
    wake(&S->first,129);
    check(futex(&S->second,0)==0);
    while(atomic_load(&S->tid)!=0){sys(124,0,0,0,0,0,0);}
    check(atomic_load(&S->done)==1);
    check(*tls()==0xa1);
    int status=-1;
    check(sys(260,pid,(long)&status,0,0,0,0)==pid);
    check(status==0 && atomic_load(PROCESS_WORD)==2);
    check(sys(207,peer,(long)&S->input[3],1,0,0,0)==1);
    check(S->input[3]=='F');
    check(sys(62,fd,0,1,0,0,0)==2);
    check(atomic_load(&S->heap)==8192);
    check(atomic_load(&S->total)==2098176);
    say("REMOTE PASS atomic=2048 heap=8192 tls=2 private=1 shared=1 offset=2 process=1 tcp=duplex\n");
    stop(0);
}
