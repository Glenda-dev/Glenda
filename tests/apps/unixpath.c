// A pathname binds the inode, not its spelling. Probe credentials across fork.
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #c, errno); return 1; } } while (0)
#define FAILS(c,e) CHECK((c)==-1 && errno==(e))
#define ADDR(a) (struct sockaddr *)&(a), sizeof(a)
static int credentials(int fd, pid_t pid, uid_t uid, gid_t gid) {
    struct ucred c;
    socklen_t len = sizeof(c);
    return !getsockopt(fd,SOL_SOCKET,SO_PEERCRED,&c,&len)
        && len==sizeof(c) && c.pid==pid && c.uid==uid && c.gid==gid;
}

static int probe(const char *dir) {
    CHECK(!chdir(dir));
    umask(0077);
    struct sockaddr_un a = { .sun_family=AF_UNIX, .sun_path="first" };
    struct sockaddr_un b = { .sun_family=AF_UNIX, .sun_path="./second" };
    struct stat st, newer;
    int s=socket(AF_UNIX,SOCK_STREAM,0), t=socket(AF_UNIX,SOCK_STREAM,0);
    CHECK(s>=0 && t>=0);
    CHECK(!bind(s,ADDR(a)) && !listen(s,3));
    FAILS(bind(t,ADDR(a)),EADDRINUSE);
    FAILS(bind(s,ADDR(b)),EINVAL);
    FAILS(lstat(b.sun_path,&st),ENOENT);
    CHECK(!lstat(a.sun_path,&st) && st.st_mode==(S_IFSOCK|0700));
    CHECK(!fstat(s,&newer) && S_ISSOCK(newer.st_mode) && newer.st_ino!=st.st_ino);
    FAILS(fchmod(s,0777),EROFS);
    CHECK(!rename(a.sun_path,b.sun_path));
    FAILS(connect(t,ADDR(a)),ENOENT);
    pid_t parent=getpid(), child=fork();
    CHECK(child>=0);
    if(!child) {
        CHECK(!setgid(65534) && !setuid(65534));
        FAILS(chmod(b.sun_path,0777),EPERM);
        FAILS(connect(t,ADDR(b)),EACCES);
        _exit(0);
    }
    int status;
    CHECK(waitpid(child,&status,0)==child && status==0);
    CHECK(!chmod(b.sun_path,0622));
    child=fork();
    CHECK(child>=0);
    if(!child) {
        CHECK(!setgid(65534) && !setuid(65534));
        CHECK(!connect(t,ADDR(b)));
        CHECK(credentials(t,parent,0,0));
        CHECK(write(t,"z",1)==1);
        _exit(0);
    }
    CHECK(waitpid(child,&status,0)==child && status==0);
    int r=accept(s,NULL,NULL);
    CHECK(r>=0 && credentials(r,child,65534,65534));
    CHECK(!unlink(b.sun_path));
    int next=socket(AF_UNIX,SOCK_STREAM,0);
    CHECK(next>=0 && !bind(next,ADDR(b)));
    CHECK(!stat(b.sun_path,&newer) && newer.st_ino!=st.st_ino);
    CHECK(!close(next));
    next=socket(AF_UNIX,SOCK_STREAM,0);
    FAILS(connect(next,ADDR(b)),ECONNREFUSED);
    CHECK(!close(next) && !unlink(b.sun_path));
    char ch;
    CHECK(read(r,&ch,1)==1 && ch=='z');
    CHECK(!close(r) && !close(s) && !close(t));

    s=socket(AF_UNIX,SOCK_DGRAM,0);
    t=socket(AF_UNIX,SOCK_DGRAM,0);
    CHECK(s>=0 && t>=0 && !bind(s,ADDR(a)));
    CHECK(!symlink(a.sun_path,b.sun_path));
    CHECK(sendto(t,"v",1,0,ADDR(b))==1);
    CHECK(read(s,&ch,1)==1 && ch=='v');
    CHECK(!unlink(b.sun_path) && !unlink(a.sun_path));
    CHECK(!close(s) && !close(t));
    return 0;
}

int main(void) {
    CHECK(!probe("/tmp"));
    CHECK(!probe("/dev/shm"));
    puts("unixpath passed");
    return 0;
}
