// A single Linux process retains its descriptors across the storage handoff.
#include <stdint.h>
#include <stdatomic.h>
#define BASE 0x2000000ul
#include "remote.h"
#ifdef WORKER
#define SH ((struct handoff *)BASE)
struct handoff { long fd; _Atomic int tid, done, resumed; char data[8]; };
void child(void) {
    long n=sys(63,SH->fd,(long)SH->data,8,0,0,0);
    // Only B can resume the read after the one-shot A mapping is gone.
    atomic_store(&SH->done,n==8 && (long)tls()==BASE+0x10000 ? 1 : -1);
    long wake=sys(98,(long)&SH->done,128,1,0,0,0);
    n=sys(63,SH->fd,(long)SH->data,8,0,0,0);
    atomic_store(&SH->resumed,wake==0 && n==8 && (long)tls()==BASE+0x10000 ? 1 : -1);
    sys(93,0,0,0,0,0,0);
    __builtin_unreachable();
}
#else
void child(void) { __builtin_trap(); }
#endif
#define say(msg) sys(64,1,(long)(msg),sizeof(msg)-1,0,0,0)
static __attribute__((noreturn)) void fail(long n) {
    say("KEEP FAIL\n");
    sys(93,n,0,0,0,0,0);
    __builtin_unreachable();
}
#define check(c) do { if (!(c)) fail(__LINE__); } while (0)
#ifdef KEEPER_HTTP
#include "keeper_http.h"
#ifdef HTTP_WIRE
#include "keeper_wire.h"
#endif
#endif
static void exchange(long fd, long op, char *buf) {
    long pos=0;
    while (pos<8) {
        long n=sys(op,fd,(long)(buf+pos),8-pos,0,0,0);
        check(n>0 && n<=8-pos);
        pos+=n;
    }
}
static void receive(long fd,const char *expected) {
    char buf[8];
    exchange(fd,63,buf);
    for(int i=0;i<8;i++) check(buf[i]==expected[i]);
}
#if defined(WORKER) || defined(REMOTE_AIO)
#define PROCESS ((_Atomic int *)0x3000000ul)
static void queue(_Atomic int *from,_Atomic int *to,int flags) {
    // CMP_REQUEUE proves the waiter is queued before releasing A.
    for (;;) {
        long moved=sys(98,(long)from,4|flags,0,1,(long)to,1);
        if (moved==1) break;
        check(moved==0 || (moved==-11 && atomic_load(from)==0));
        sys(124,0,0,0,0,0,0);
    }
    check(sys(98,(long)from,1|flags,1,0,0,0)==0);
}
static void wake_once(_Atomic int *word,int flags) {
    check(sys(98,(long)word,1|flags,1,0,0,0)==1);
    check(sys(98,(long)word,1|flags,1,0,0,0)==0);
}
#endif
#ifdef WAIT_OWNER
#include "keeper_wait.h"
#endif
#if defined(__x86_64__)
__attribute__((force_align_arg_pointer))
#endif
__attribute__((noreturn)) void _start(void) {
#if defined(WORKER) || defined(REMOTE_AIO)
    check(sys(222,(long)PROCESS,4096,3,0x21,-1,0)==(long)PROCESS);
#ifdef BLOCKED
    volatile unsigned *private=(volatile unsigned *)0x3100000ul;
    check(sys(222,(long)private,4096,3,0x22,-1,0)==(long)private);
    *private=17;
#endif
    atomic_store(PROCESS,1);
    long pid=sys(220,17,0,0,0,0,0);
    check(pid>=0);
    if (!pid) {
        check(sys(98,(long)PROCESS,0,1,0,0,0)==0);
#ifdef BLOCKED
        check(*private==17);
        *private=23;
        check(*private==23);
#endif
        atomic_store(PROCESS,2);
        sys(93,0,0,0,0,0,0);
        __builtin_unreachable();
    }
    queue(PROCESS,PROCESS+1,0);
#ifdef WAIT_OWNER
    long children=begin_words();
#endif
#endif
#ifdef KEEPER_HTTP
    long master=start_server();
#ifdef DIRECT
    long listener=sys(198,2,1,0,0,0,0);
#else
    long http=connect_server(500);
#endif
#endif
    long file=sys(56,-100,(long)"/handoff",2,0,0,0);
    check(file>=0);
#ifdef WAIT_OWNER
    long cold=sys(56,-100,(long)"/input",0,0,0,0);
    check(cold==5 && cold!=file);
#ifdef HTTP_WIRE
#ifndef DIRECT
    char packet[1034];
#endif
    long alias=sys(23,file,0,0,0,0,0);
    check(alias>=0&&alias!=file);
#endif
#endif
#ifndef DIRECT
    long listener=sys(198,2,1,0,0,0,0);
#endif
    static const unsigned char address[16]={2,0,0x46,0xa0,127,0,0,1};
    check(listener>=0 && !sys(200,listener,(long)address,16,0,0,0));
    check(!sys(201,listener,8,0,0,0,0));
    long old=sys(202,listener,0,0,0,0,0);
    check(old>=0);
    char data[8];
    receive(old,"before-A");
#ifdef WORKER
    long grant=sys(56,-100,(long)"/grant",2,0,0,0);
    check(grant>=0 && sys(222,BASE,2ul<<20,3,1,grant,0)==BASE);
    check(set_tls()==0);
    SH->fd=file;
    check(spawn(0x390f00,BASE+(2ul<<20),(long)&SH->tid,BASE+0x10000,(long)&SH->tid)>1);
    while (!atomic_load(&SH->done)) sys(124,0,0,0,0,0,0);
    queue(&SH->done,&SH->resumed,128);
    check(atomic_load(&SH->done)==1);
    for (int i=0;i<8;i++) data[i]=SH->data[i];
    say("KEEP child resumed on B\n");
#else
    exchange(file,63,data);
#endif
    check(sys(62,file,0,1,0,0,0)==8);
#ifdef KEEPER_HTTP
#ifdef DIRECT
    exchange(old,64,data);
    receive(old,"verified");
#elif defined(HTTP_WIRE)
    forward_http(old,http,data,packet);
#else
    range(http,"0-7",data);
#endif
    say("KEEP HTTP first 206\n");
#endif
#if defined(HTTP_WIRE) && !defined(DIRECT)
    send_http(old,packet);
#else
    exchange(old,64,data);
#endif
    say("KEEP open offset=8\n");
    receive(old,"after--A");
#ifdef BLOCKED
    char replacement[8];
    exchange(old,63,replacement);
    check(!sys(38,-100,(long)"/handoff",-100,(long)"/renamed",0,0));
    long create=sys(56,-100,(long)"/handoff",0xc2,0644,0,0);
    check(create>=0 && create!=file);
    exchange(create,64,replacement);
    check(!sys(57,create,0,0,0,0,0));
    long fresh=sys(56,-100,(long)"/handoff",0,0,0,0);
    check(fresh>=0 && fresh!=file);
    receive(fresh,replacement);
    check(!sys(57,fresh,0,0,0,0,0));
    say("KEEP replacement first-read=8\n");
#endif
    check(sys(62,file,0,1,0,0,0)==8);
#if defined(WORKER) || defined(REMOTE_AIO)
#ifdef WAIT_OWNER
    end_words(children);
#endif
    wake_once(PROCESS+1,0);
    int status=-1;
    check(sys(260,pid,(long)&status,0,0,0,0)==pid && status==0 && atomic_load(PROCESS)==2);
#ifdef REMOTE_AIO
#ifdef BLOCKED
    check(*private==17);
    say("KEEP private parent=17 child=23\n");
#endif
    say("KEEP wake shared=1 duplicate=0\n");
#endif
#endif
#ifdef WORKER
    wake_once(&SH->resumed,128);
    while (atomic_load(&SH->tid)) sys(124,0,0,0,0,0,0);
    check(atomic_load(&SH->resumed)==1);
    for (int i=0;i<8;i++) data[i]=SH->data[i];
    say("KEEP wake private=1 shared=1 duplicates=0 read=8\n");
#elif defined(HTTP_WIRE)
    check(sys(62,alias,0,1,0,0,0)==8);
    exchange(alias,63,data);
#else
    exchange(file,63,data);
#endif
    check(sys(62,file,0,1,0,0,0)==16);
    exchange(file,64,"Linux-B!");
    check(sys(62,file,0,1,0,0,0)==24);
#ifdef HTTP_WIRE
    check(sys(62,alias,0,1,0,0,0)==24);
    check(!sys(57,alias,0,0,0,0,0));
    say("KEEP alias cursor=24 closed=1\n");
#endif
#ifdef KEEPER_HTTP
#ifdef BLOCKED
#ifdef DIRECT
    exchange(old,64,data);
    receive(old,"verified");
#elif defined(HTTP_WIRE)
    forward_http(old,http,data,packet);
#else
    fetch(http,"GET /renamed HTTP/1.1\r\nHost: localhost\r\nRange: bytes=8-15\r\n\r\n",data);
#endif
#else
    range(http,"8-15",data);
#endif
    say("KEEP HTTP reused 206\n");
#endif
#if defined(HTTP_WIRE) && !defined(DIRECT)
    send_http(old,packet);
#else
    exchange(old,64,data);
#endif
    say("KEEP same-fd offset=24\n");
    long other=sys(202,listener,0,0,0,0,0);
    check(other>=0 && other!=old);
    receive(other,"confirm!");
#ifdef WAIT_OWNER
    unsigned char page[4096];
    check(sys(67,cold,(long)page,4096,16384,0,0)==4096);
    for(unsigned j=0;j<4096;j++) check(page[j]==(j+16384)%251);
    check(!sys(57,cold,0,0,0,0,0));
    say("KEEP cold pread verified=4096\n");
#endif
    check(sys(62,file,16,0,0,0,0)==16);
    exchange(file,63,data);
#ifdef KEEPER_HTTP
#ifndef DIRECT
    long next=connect_server(1);
    check(next!=http);
#endif
#ifdef BLOCKED
    for(int i=0;i<8;i++) {
        check(data[i]=="Linux-B!"[i]);
        data[i]=replacement[i];
    }
#ifdef DIRECT
    exchange(other,64,data);
    receive(other,"verified");
#elif defined(HTTP_WIRE)
    forward_http(other,next,data,packet);
#else
    range(next,"0-7",data);
#endif
#else
    range(next,"16-23",data);
#endif
    say("KEEP HTTP fresh 206\n");
#ifndef DIRECT
    check(!sys(57,http,0,0,0,0,0));
    check(!sys(57,next,0,0,0,0,0));
#endif
    check(!sys(129,master,3,0,0,0,0));
    int exitcode=-1;
    check(sys(260,master,(long)&exitcode,0,0,0,0)==master && !exitcode);
    say("KEEP HTTP graceful\n");
#endif
#if defined(HTTP_WIRE) && !defined(DIRECT)
    send_http(other,packet);
#else
    exchange(other,64,data);
#endif
    say("KEEP PASS new-connection\n");
    for(int i=0;i<48;i++) sys(124,0,0,0,0,0,0);
    check(!sys(57,file,0,0,0,0,0));
    check(!sys(57,other,0,0,0,0,0));
    check(!sys(57,old,0,0,0,0,0));
    check(!sys(57,listener,0,0,0,0,0));
    sys(93,0,0,0,0,0,0);
    __builtin_unreachable();
}
