// PID 1 forwards each external eight-byte command as an HTTP range request.
// The server runs from Alpine packages and opens the same volume cache file.
static long start_server(void) {
    long pid=sys(220,17,0,0,0,0,0);
    check(pid>=0);
    if (!pid) {
        static char *const args[]={"/usr/sbin/nginx","-c","/etc/nginx/nginx.conf",0};
        static char *const env[]={"TZ=UTC",0};
        sys(221,(long)args[0],(long)args,(long)env,0,0,0);
        fail(99);
    }
    return pid;
}
static long connect_server(int attempts) {
    static const unsigned char addr[16]={2,0,0x46,0xa1,127,0,0,1};
    while (attempts--) {
        long fd=sys(198,2,1,0,0,0,0);
        check(fd>=0);
        if (!sys(203,fd,(long)addr,16,0,0,0)) return fd;
        check(!sys(57,fd,0,0,0,0,0));
        long pause[2]={0,100000000};
        sys(101,(long)pause,0,0,0,0,0);
    }
    fail(98);
}
#define range(fd,span,data) fetch(fd,"GET /handoff HTTP/1.1\r\nHost: localhost\r\nRange: bytes=" span "\r\n\r\n",data)
static void fetch(long fd,const char *request,char *data) {
    int len=0;
    while (request[len]) len++;
    check(sys(64,fd,(long)request,len,0,0,0)==len);
    unsigned end=0,header=0,count=0;
    while(count<8) {
        char buf[1024];
        long n=sys(63,fd,(long)buf,sizeof buf,0,0,0);
        check(n>0);
        for(long i=0;i<n;i++) {
            if (end!=0x0d0a0d0a) {
                if (header<13) check(buf[i]=="HTTP/1.1 206 "[header]);
                check(++header<=4096);
                end=(end<<8)|(unsigned char)buf[i];
            } else {
                check(count<8 && buf[i]==data[count]);
                data[count++]=buf[i];
            }
        }
    }
}
