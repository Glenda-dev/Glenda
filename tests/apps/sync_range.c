// Force real journaled writeback through both normal and mapped file IO.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
#define FAILS(c,e) CHECK((c)==-1 && errno==(e))
static long flush(int fd, int64_t offset, int64_t count, unsigned flags) {
    return syscall(SYS_sync_file_range, fd, offset, count, flags);
}
int main(void) {
    int fd=open("/range-test",O_RDWR|O_CREAT|O_EXCL,0600);
    CHECK(fd>=0 && !ftruncate(fd,12288));
    int path=open("/range-test",O_PATH), dev=open("/dev/null",O_WRONLY);
    int pair[2], pipes[2];
    CHECK(path>=0 && dev>=0 && !socketpair(AF_UNIX,SOCK_STREAM,0,pair) && !pipe(pipes));
    FAILS(flush(-1,-1,1,8),EBADF);
    FAILS(flush(path,0,0,0),EBADF);
    FAILS(flush(dev,0,0,2),ESPIPE);
    FAILS(flush(pair[0],0,0,0),ESPIPE);
    FAILS(flush(pipes[1],0,0,7),ESPIPE);
    FAILS(flush(fd,0,1,8),EINVAL);
    FAILS(flush(fd,-1,0,1),EINVAL);
    FAILS(flush(fd,2,-1,4),EINVAL);
    FAILS(flush(fd,INT64_MAX,1,7),EINVAL);
    CHECK(write(fd,"A",1)==1);
    char *p=mmap(NULL,8192,PROT_READ|PROT_WRITE,MAP_SHARED,fd,4096);
    CHECK(p!=MAP_FAILED);
    p[0]='B'; p[8191]='C';
    CHECK(write(1,"range begin\n",12)==12);
    CHECK(!flush(fd,0,1,0) && !flush(fd,0,0,5));
    CHECK(!flush(fd,4095,2,2));
    CHECK(!flush(fd,8192,0,7));
    CHECK(!mprotect(p,8192,PROT_NONE));
    int ro=open("/range-test",O_RDONLY);
    CHECK(ro>=0 && !flush(ro,0,0,3));
    CHECK(write(1,"range end\n",10)==10);
    CHECK(!munmap(p,8192) && !close(fd) && !close(ro));
    puts("sync_range passed");
    return 0;
}
