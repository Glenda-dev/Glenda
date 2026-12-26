// A single Linux process retains its descriptors across the storage handoff.
#include <stdint.h>
#include <stdatomic.h>
#define BASE 0x2000000ul
#include "remote.h"
#ifdef WORKER
#define SH ((struct handoff *)BASE)
struct handoff { long fd; _Atomic int tid, done; char data[8]; };
void child(void) {
    long n=sys(63,SH->fd,(long)SH->data,8,0,0,0);
    // Only B can resume the read after the one-shot A mapping is gone.
    atomic_store(&SH->done,n==8 && (long)tls()==BASE+0x10000 ? 1 : -1);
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
#if defined(__x86_64__)
__attribute__((force_align_arg_pointer))
#endif
__attribute__((noreturn)) void _start(void) {
    long file=sys(56,-100,(long)"/handoff",2,0,0,0);
    check(file>=0);
    long listener=sys(198,2,1,0,0,0,0);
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
    while (atomic_load(&SH->tid)) sys(124,0,0,0,0,0,0);
    check(atomic_load(&SH->done)==1);
    for (int i=0;i<8;i++) data[i]=SH->data[i];
    say("KEEP child resumed on B\n");
#else
    exchange(file,63,data);
#endif
    check(sys(62,file,0,1,0,0,0)==8);
    exchange(old,64,data);
    say("KEEP open offset=8\n");
    receive(old,"after--A");
    check(sys(62,file,0,1,0,0,0)==8);
    exchange(file,63,data);
    check(sys(62,file,0,1,0,0,0)==16);
    exchange(file,64,"Linux-B!");
    check(sys(62,file,0,1,0,0,0)==24);
    exchange(old,64,data);
    say("KEEP same-fd offset=24\n");
    long other=sys(202,listener,0,0,0,0,0);
    check(other>=0 && other!=old);
    receive(other,"confirm!");
    check(sys(62,file,16,0,0,0,0)==16);
    exchange(file,63,data);
    exchange(other,64,data);
    say("KEEP PASS new-connection\n");
    for(int i=0;i<48;i++) sys(124,0,0,0,0,0,0);
    check(!sys(57,file,0,0,0,0,0));
    check(!sys(57,other,0,0,0,0,0));
    check(!sys(57,old,0,0,0,0,0));
    check(!sys(57,listener,0,0,0,0,0));
    sys(93,0,0,0,0,0,0);
    __builtin_unreachable();
}
