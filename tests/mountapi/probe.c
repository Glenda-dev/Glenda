#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { fprintf(stderr,"check %d errno %d\n",__LINE__,errno); return 1; } } while (0)
#define FAIL(x,y) CHECK((x)==-1 && errno==(y))
#define CONFIG(fd,cmd,k,v) syscall(431,fd,cmd,k,v,0)
#define PICK(fd) syscall(433,fd,"",12)
#define ATTR(fd) syscall(442,fd,"",0x1000,&attr,sizeof attr)

static int unprivileged(void) {
    if (!geteuid()) CHECK(setuid(65534)==0);
    CHECK(geteuid()!=0);
    FAIL(syscall(430,"tmpfs",1),EPERM);
    FAIL(syscall(428,AT_FDCWD,"/",O_CLOEXEC|1),EPERM);
    int fd=syscall(428,AT_FDCWD,"/",O_CLOEXEC);
    CHECK(fd>=0 && fcntl(fd,F_GETFD)==FD_CLOEXEC);
    FAIL(PICK(fd),EPERM);
    CHECK(close(fd)==0);
    return 0;
}

int main(int argc,char **argv) {
    if (argc==1) return unprivileged();
    CHECK(argc==2 && !strcmp(argv[1],"--private-glenda") && !geteuid());
    pid_t child=fork();
    CHECK(child>=0);
    if (!child) _exit(unprivileged());
    int status;
    CHECK(waitpid(child,&status,0)==child && status==0);
    const char *target="/run/lock";
    CHECK(mkdir(target,0755)==0 || errno==EEXIST);
    int cover=open("/run/lock/covered",O_CREAT|O_EXCL|O_RDWR,0600);
    CHECK(cover>=0 && close(cover)==0);
    FAIL(syscall(428,AT_FDCWD,"/",0x8000),EINVAL);
    FAIL(syscall(442,-1,NULL,0,NULL,0),EINVAL);
    FAIL(syscall(430,"tmpfs",2),EINVAL);
    FAIL(syscall(430,"unknown-fs",1),ENODEV);
    FAIL(CONFIG(-1,6,NULL,NULL),EINVAL);
    FAIL(CONFIG(512,6,NULL,NULL),EBADF);
    int ctx=syscall(430,"tmpfs",1);
    CHECK(ctx>=0 && fcntl(ctx,F_GETFD)==FD_CLOEXEC);
    FAIL(syscall(432,ctx,1,0),EINVAL);
    FAIL(CONFIG(ctx,1,"mode","999"),EINVAL);
    CHECK(!CONFIG(ctx,1,"source","tmpfs"));
    CHECK(!CONFIG(ctx,1,"mode","1700"));
    CHECK(!CONFIG(ctx,1,"size","4k"));
    CHECK(!CONFIG(ctx,6,NULL,NULL));
    FAIL(CONFIG(ctx,6,NULL,NULL),EBUSY);
    int tree=syscall(432,ctx,1,0);
    CHECK(tree>=0 && fcntl(tree,F_GETFD)==FD_CLOEXEC);
    int alias=dup(tree);
    CHECK(alias>=0 && !close(tree) && !close(ctx));
    struct stat st;
    CHECK(!fstat(alias,&st) && S_ISDIR(st.st_mode) && (st.st_mode&07777)==01700);
    unsigned long attr[4]={6,6,0,0};
    FAIL(ATTR(alias),EINVAL);
    attr[1]=0;
    CHECK(!ATTR(alias));
    FAIL(syscall(429,alias,"",AT_FDCWD,target,0),EINVAL);
    CHECK(!stat("/run/lock/covered",&st));
    CHECK(!syscall(429,alias,"",AT_FDCWD,target,4));
    FAIL(stat("/run/lock/covered",&st),ENOENT);
    int file=openat(alias,"payload",O_CREAT|O_EXCL|O_RDWR,0600);
    CHECK(file>=0);
    FAIL(ftruncate(file,4097),ENOSPC);
    CHECK(!ftruncate(file,4096));
    struct statfs fs;
    CHECK(!fstatfs(file,&fs) && fs.f_blocks==1 && !fs.f_bfree);
    CHECK(!close(alias));
    int path=syscall(428,AT_FDCWD,target,O_CLOEXEC);
    CHECK(path>=0 && fcntl(path,F_GETFD)==FD_CLOEXEC);
    int pick=PICK(path);
    CHECK(pick>=0 && !close(path));
    CHECK(!CONFIG(pick,1,"size","8k"));
    CHECK(!CONFIG(pick,0,"rw",NULL));
    CHECK(!CONFIG(pick,7,NULL,NULL));
    CHECK(!ftruncate(file,4097) && !close(file));
    FAIL(umount(target),EBUSY);
    CHECK(!close(pick) && !umount(target));
    CHECK(!unlink("/run/lock/covered"));
    puts("MOUNT_API_PASS");
    return 0;
}
