// Optional, single outstanding request. Times are guest-clock nanoseconds.
struct sample { word block, net; };
static struct sample results[IO_SAMPLES];

static word raw_clock(void) {
    word ts[2];
    if (sys(113,4,(word)ts,0,0,0)) return 0; // CLOCK_MONOTONIC_RAW
    return ts[0]*1000000000 + ts[1];
}

static char *decimal(char *dst, word value) {
    char tmp[20];
    unsigned n=0;
    do {tmp[n++]='0'+value%10;value/=10;} while(value);
    while(n) *dst++=tmp[--n];
    return dst;
}

static int sample_io(void) {
    // AArch64 O_DIRECT differs from the asm-generic flag. The independent
    // sample sector leaves the reboot persistence marker at 4096 intact.
    long fd=open("/dev/vda", 2|0200000);
    // An independent short read must surface as EIO. Reuse the same fd for
    // the measured requests so a poisoned queue also fails this test.
    if (fd<0 || sys(67,fd,(word)sector,512,8388608,0)!=-5) return 0;
    say("VM1 block EIO ok\n");
    for (unsigned n=0;n<IO_SAMPLES;n++) {
        for (unsigned i=0;i<512;i++) sector[i]=(unsigned char)(n+i*73);
        word begin=raw_clock();
        if (sys(68,fd,(word)sector,512,8192,0)!=512 || sys(82,fd,0,0,0,0)) return 0;
        for (unsigned i=0;i<512;i++) sector[i]=0;
        if (sys(67,fd,(word)sector,512,8192,0)!=512) return 0;
        word end=raw_clock();
        if (!begin || end<=begin) return 0;
        results[n].block=end-begin;
        for (unsigned i=0;i<512;i++)
            if (sector[i]!=(unsigned char)(n+i*73)) return 0;
        begin=raw_clock();
        if (!network()) return 0;
        end=raw_clock();
        if (!begin || end<=begin) return 0;
        results[n].net=end-begin;
    }
    if (sys(57,fd,0,0,0,0)) return 0;
    // Emit raw observations after both measured paths have stopped.
    for (unsigned i=0;i<IO_SAMPLES;i++) {
        static char line[80]={'V','M','1',' ','I','O',' '};
        char *p=decimal(line+7,i);
        *p++=' ';
        p=decimal(p,results[i].block);
        *p++=' ';
        p=decimal(p,results[i].net);
        *p++='\n';
        if (sys(64,1,(word)line,p-line,0,0)!=p-line) return 0;
    }
    return 1;
}
