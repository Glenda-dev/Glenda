// Preserve both external HTTP messages, including the client's nonce.
// Length prefixes are private to the B controller and PID 1.
static void exact(long fd,long nr,char *data,long count) {
    while (count>0){
        long n=sys(nr,fd,(long)data,count,0,0,0);
        check(n>0&&n<=count);
        data+=n;
        count-=n;
    }
}
static void forward_http(long control,long http,const char *expected,char *packet){
    unsigned short len;
    char *buf=packet+2;
    exact(control,63,(char *)&len,2);
    check(len>0 && len<=1024);
    exact(control,63,buf,len);
    exact(http,64,buf,len);
    unsigned delimiter=0,header=0,n=0;
    while (!header || n<header+8){
        long added=sys(63,http,(long)(buf+n),1024-n,0,0,0);
        check(added>0);
        while(added-->0){
            if (!header){
                delimiter=(delimiter<<8)|(unsigned char)buf[n];
                if (delimiter==0x0d0a0d0a) header=n+1;
            }else check(n<header+8 && buf[n]==expected[n-header]);
            n++;
        }
    }
    packet[0]=n;
    packet[1]=n>>8;
    for(int i=0;i<8;i++) buf[n+i]=expected[i];
}
static void send_http(long control,char *packet){
    unsigned n=(unsigned char)packet[0]+((unsigned char)packet[1]<<8);
    exact(control,64,packet,n+10);
}
