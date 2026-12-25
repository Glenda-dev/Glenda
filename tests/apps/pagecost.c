// Separate eager anonymous mappings, first writes, later stores and fork.
#define _GNU_SOURCE
#include <stdint.h>
#include <string.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <stdlib.h>
static uint64_t now(void) {
    struct timespec t;
    if(clock_gettime(CLOCK_MONOTONIC,&t)) abort();
    return (uint64_t)t.tv_sec*1000000000+t.tv_nsec;
}
int main(int argc, char **argv) {
    if (argc > 2 || (argc == 2 && strcmp(argv[1],"tracked")))return 8;
    if (argc == 2) {
        volatile char *p=mmap(NULL,4096,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
        if(p==MAP_FAILED)return 6;
        *p=42;
        if(madvise((void *)p,4096,MADV_FREE) || munmap((void *)p,4096))return 7;
        puts("MADV_FREE enabled");
    }
    const size_t n=128*4096;
    for(int i=0;i<9;i++) {
        uint64_t start=now();
        volatile char *p=mmap(NULL,n,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
        if(p==MAP_FAILED)return 1;
        uint64_t first=now();
        for(size_t j=0;j<n;j+=4096)p[j]=17;
        uint64_t next=now();
        for(size_t j=0;j<n;j+=4096)p[j]++;
        uint64_t forked=now();
        pid_t pid=fork();
        if(pid<0)return 2;
        if(!pid){
            for(size_t j=0;j<n;j+=4096)p[j]++;
            _exit(0);
        }
        int status;
        if(waitpid(pid,&status,0)!=pid || status)return 3;
        uint64_t done=now();
        for(size_t j=0;j<n;j+=4096)if(p[j]!=18)return 4;
        if(munmap((void *)p,n))return 5;
        printf("pagecost %llu %llu %llu %llu\n",(unsigned long long)(first-start),
               (unsigned long long)(next-first),(unsigned long long)(forked-next),
               (unsigned long long)(done-forked));
    }
    puts("pagecost passed");
    return 0;
}
