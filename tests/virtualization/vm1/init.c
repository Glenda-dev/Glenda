// AArch64 Linux initramfs workload. This file is compiled only for the
// unmodified Linux guest, never linked into Glenda or its native runtime.
typedef unsigned long word;
static long sys(long nr, word a, word b, word c, word d, word e) {
    register long x8 __asm__("x8") = nr;
    register word x0 __asm__("x0") = a, x1 __asm__("x1") = b;
    register word x2 __asm__("x2") = c, x3 __asm__("x3") = d, x4 __asm__("x4") = e;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x8), "r"(x1), "r"(x2), "r"(x3), "r"(x4) : "memory", "cc");
    return (long)x0;
}
#include "net.h"
static long open(const char *path, word flags) {
    return sys(56, -100, (word)path, flags, 0, 0);
}
static void say(const char *s) {
    word n=0;
    while (s[n]) ++n;
    sys(64, 1, (word)s, n, 0, 0);
}
static void mount(const char *name,const char *dir) {
    sys(34,-100,(word)dir,0755,0,0);
    sys(40,(word)name,(word)dir,(word)name,0,0);
}
static void poweroff(void) {
    sys(142,0xfee1dead,672274793,0x4321fedc,0,0);
    for (;;) sys(124,0,0,0,0,0);
}
static unsigned char sector[512] __attribute__((aligned(4096)));
static int block(void) {
    long fd=open("/dev/vda", 2);
    if (fd<0 || sys(67,fd,(word)sector,512,4096,0)!=512) return 0;
    if (sector[0]=='G' && sector[1]=='V') {
        for (int i=2;i<512;++i)
            if (sector[i]!=(unsigned char)(i*37+11)) return 0;
        say("VM1 block persisted\n");
    }
    sector[0]='G'; sector[1]='V';
    for (int i=2;i<512;++i) sector[i]=(unsigned char)(i*37+11);
    if (sys(68,fd,(word)sector,512,4096,0)!=512 || sys(82,fd,0,0,0,0)) return 0;
    sys(57,fd,0,0,0,0);
    return 1;
}
#include "hotplug.h"
#ifdef IO_SAMPLES
#include "samples.h"
#endif
void _start(void) {
    say("VM1 Linux /init\n");
    mount("devtmpfs","/dev");
    mount("sysfs","/sys");
    mount("proc","/proc");
    word cpus=0;
    if (sys(123,0,sizeof(cpus),(word)&cpus,0,0)>0 && cpus==3) {
        word cpu=2;
        unsigned int id=0;
        if (!sys(122,0,sizeof(cpu),(word)&cpu,0,0) && !sys(168,(word)&id,0,0,0,0) && id==1) {
            cpu=1;
            if (!sys(122,0,sizeof(cpu),(word)&cpu,0,0) && !sys(168,(word)&id,0,0,0,0) && id==0)
                say("VM1 SMP migrated 0-1-0\n");
        }
    }
    say(hotplug()?"VM1 hotplug off-on ok\n":"VM1 hotplug failure\n");
    say(block()?"VM1 block flush ok\n":"VM1 no block\n");
    say(network()?"VM1 net peer ok\n":"VM1 no net reply\n");
#ifdef IO_SAMPLES
    if (!sample_io()) {
        say("VM1 sample failure\n");
        poweroff();
    }
#endif
    say("VM1 console ready\n");
    char input[64];
    long count=sys(63,0,(word)input,sizeof(input),0,0);
    if (count>0) {
        say("VM1 echo ");
        sys(64,1,(word)input,count,0,0);
    }
    if (count==6 && input[0]=='r' && input[1]=='e' && input[2]=='s' &&
        input[3]=='e' && input[4]=='t' && input[5]=='\n') {
        say("VM1 reboot\n");
        sys(142,0xfee1dead,672274793,0x01234567,0,0);
        say("VM1 reboot failed\n");
    }
    say("VM1 poweroff\n");
    poweroff();
}
