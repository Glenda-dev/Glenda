// Each signed test key refers to a distinct word on the shared anonymous page.
static long timed(int i,long secs,long nanos) {
    long timeout[2]={secs,nanos};
    return sys(98,(long)(PROCESS+2+i),0,1,(long)timeout,0,0);
}
static long release(int i) {
    return sys(98,(long)(PROCESS+2+i),1,1,0,0,0);
}
static void ready(int i) {
    while (atomic_load(PROCESS+i)!=1) sys(124,0,0,0,0,0,0);
}
static long begin_words(void) {
    for(int i=2;i<6;i++) atomic_store(PROCESS+i,1);
    long child=sys(220,17,0,0,0,0,0);
    check(child>=0);
    if (!child) {
        atomic_store(PROCESS+6,1);
        check(!timed(0,90,0));
        check(timed(1,0,50000000)==-110);
        atomic_store(PROCESS+7,1);
        check(!timed(2,120,0));
        sys(93,0,0,0,0,0,0);
        __builtin_unreachable();
    }
    ready(6);
    long count;
    while ((count=release(0))==0) sys(124,0,0,0,0,0,0);
    check(count==1 && !release(0));
    ready(7);
    check(!release(1));
    long other=sys(220,17,0,0,0,0,0);
    check(other>=0);
    if (!other) {
        atomic_store(PROCESS+8,1);
        check(timed(3,20,0)==-110);
        sys(93,0,0,0,0,0,0);
        __builtin_unreachable();
    }
    ready(8);
    say("KEEP source wake=1 timeout=1\n");
    return (child<<32)|other;
}
static void end_words(long children) {
    check(release(2)==1 && !release(2));
    for(int i=0;i<2;i++){
        int status=-1;
        long child=(unsigned)children;
        check(sys(260,child,(long)&status,0,0,0,0)==child && status==0);
        children>>=32;
    }
    check(!release(3));
    say("KEEP target wake=1 timeout=1\n");
}
