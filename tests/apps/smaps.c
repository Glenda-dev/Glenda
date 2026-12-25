// Check the dirty transition, retained data and isolation across fork.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
#define FAILS(c,e) CHECK((c)==-1 && errno==(e))

static int dirty(char *ptr, const char *field) {
    FILE *f=fopen("/proc/self/smaps","r");
    if (!f) return -2;
    char line[160];
    int match=0, result=-1;
    unsigned long lo,hi;
    while (fgets(line,sizeof(line),f)) {
        if (sscanf(line,"%lx-%lx",&lo,&hi)==2)
            match=lo<=(unsigned long)ptr && (unsigned long)ptr<hi;
        if (match && sscanf(line,field,&result)==1) break;
    }
    fclose(f);
    return result;
}
#define PRIVATE(p) dirty(p,"Private_Dirty: %d")
#define SHARED(p) dirty(p,"Shared_Dirty: %d")
#define UNKNOWN(p) dirty(p,"Dirty_Unknown: %d")
static char *eager(int size) {
    return mmap(NULL,size,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
}
int main(int argc, char **argv) {
    int size=getpagesize();
    char *old=eager(size);
    CHECK(old!=MAP_FAILED);
    if (argc==2 && !strcmp(argv[1],"free")) {
        *(volatile char *)old=23;
        CHECK(madvise(old,size,MADV_FREE)==0);
        char *fresh=eager(size);
        CHECK(fresh!=MAP_FAILED && PRIVATE(fresh)==0 && PRIVATE(old)==0 && old[0]==23);
        *(volatile char *)old=23;
        CHECK(PRIVATE(old)>=size/1024);
        puts("smaps dirty isolation passed");
        return 0;
    }
    CHECK(UNKNOWN(old)>=size/1024 && PRIVATE(old)==-1 && SHARED(old)==-1);
    *(volatile char *)old=0;
    CHECK(PRIVATE(old)>=size/1024 && UNKNOWN(old)==-1);
    CHECK(munmap(old,size)==0);
    old=mmap(old,size,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS|MAP_FIXED,-1,0);
    CHECK(old!=MAP_FAILED && PRIVATE(old)==0);
    CHECK(munmap(old,size)==0);
    if (argc==2 && !strcmp(argv[1],"exec")) {
        execl("/smaps","smaps","free",NULL);
        return 1;
    }
    int exe=open("/smaps",O_RDONLY);
    CHECK(exe>=0);
    char *file=mmap(NULL,size,PROT_READ,MAP_PRIVATE,exe,0);
    CHECK(file!=MAP_FAILED && PRIVATE(file)==0);
    FAILS(madvise(file,size,MADV_FREE),EINVAL);
    CHECK(munmap(file,size)==0);
    file=mmap(NULL,size,PROT_READ,MAP_SHARED,exe,0);
    CHECK(file!=MAP_FAILED);
    FAILS(madvise(file,size,MADV_FREE),EINVAL);
    CHECK(munmap(file,size)==0);
    char *output=eager(size);
    CHECK(output!=MAP_FAILED && PRIVATE(output)==0);
    CHECK(read(exe,output,4)==4 && memcmp(output,"\177ELF",4)==0);
    CHECK(PRIVATE(output)>=size/1024 && munmap(output,size)==0 && close(exe)==0);
    char *region=mmap(NULL,size*5,PROT_NONE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    CHECK(region!=MAP_FAILED);
    char *a=region+size, *b=a+size;
    CHECK(mprotect(a,size*3,PROT_READ|PROT_WRITE)==0);
    CHECK(PRIVATE(a)==0);
    a[0]=17; b[0]=42; b[size]=28;
    CHECK(PRIVATE(a)>=size/1024);
    FAILS(madvise(a+1,size,MADV_FREE),EINVAL);
    CHECK(madvise(a,size+1,MADV_FREE)==0);
    CHECK(a[0]==17 && b[0]==42 && PRIVATE(a)==0 && PRIVATE(b)==0);
    CHECK(PRIVATE(b+size)>=size/1024);
    CHECK(mprotect(a,size,PROT_READ)==0 && mprotect(a,size,PROT_READ|PROT_WRITE)==0);
    *(volatile char *)a=17;
    CHECK(PRIVATE(a)==size/1024);
    CHECK(munmap(b+size,size)==0);
    FAILS(madvise(a,3*size,MADV_FREE),ENOMEM);
    CHECK(PRIVATE(a)==size/1024);
    int fd=open("/proc/self/smaps",O_RDONLY);
    CHECK(fd>=0);
    pid_t pid=fork();
    CHECK(pid>=0);
    if (!pid) {
        char buf[80];
        char *fresh=eager(size);
        CHECK(fresh!=MAP_FAILED && PRIVATE(fresh)==0);
        FAILS(read(fd,buf,sizeof(buf)),EACCES);
        snprintf(buf,sizeof(buf),"/proc/%d/smaps",getppid());
        FAILS(open(buf,O_RDONLY),EACCES);
        CHECK(SHARED(a)==size/1024 && SHARED(b)==0);
        CHECK(madvise(a,size,MADV_FREE)==0 && a[0]==17);
        a[0]=31;
        CHECK(SHARED(a)==0 && PRIVATE(a)==size/1024);
        return 0;
    }
    int status;
    CHECK(waitpid(pid,&status,0)==pid && status==0);
    CHECK(a[0]==17 && b[0]==42 && PRIVATE(a)==size/1024);
    CHECK(close(fd)==0 && munmap(region,size*5)==0);
    execl("/smaps","smaps","exec",NULL);
    return 1;
}
