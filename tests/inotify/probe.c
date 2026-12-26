// Compile natively or for the target LP64 Linux libc. Run in a writable directory.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/inotify.h>
#include <sys/ioctl.h>
#include <sys/select.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "inotify line %d: %s errno=%d\n", __LINE__, #c, errno); exit(1); } } while (0)
static _Alignas(8) unsigned char bytes[4096];

static uint32_t event(int fd, int wd, uint32_t mask, const char *name)
{
    size_t len = name ? 32 : 16;
    CHECK(read(fd, bytes, len) == (ssize_t)len);
    const struct inotify_event *ev = (void *)bytes;
    CHECK(ev->wd == wd && ev->mask == mask && ev->len == len - 16);
    if (name)
        CHECK(memchr(ev->name, 0, ev->len) && strcmp(ev->name, name) == 0);
    return ev->cookie;
}

static void ready(int fd, int expected)
{
    struct pollfd p = {.fd=fd, .events=POLLIN};
    CHECK(poll(&p, 1, 0) == expected);
    CHECK(p.revents == (expected ? POLLIN : 0));
    fd_set set;
    FD_ZERO(&set);
    FD_SET(fd, &set);
    struct timeval tv = {0};
    CHECK(select(fd + 1, &set, NULL, NULL, &tv) == expected);
    CHECK(!!FD_ISSET(fd, &set) == expected);
}

int main(void)
{
    char dir[] = "notify-XXXXXX";
    CHECK(mkdtemp(dir) && chdir(dir) == 0);
    CHECK(inotify_init1(1) == -1 && errno == EINVAL);
    int fd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
    CHECK(fd >= 0 && (fcntl(fd,F_GETFD) & FD_CLOEXEC) && (fcntl(fd,F_GETFL) & O_NONBLOCK));
    CHECK(inotify_add_watch(fd,"missing",IN_ATTRIB) == -1 && errno == ENOENT);
    CHECK(inotify_add_watch(fd,".",0) == -1 && errno == EINVAL);
    CHECK(inotify_rm_watch(fd,123456) == -1 && errno == EINVAL);
    int wd = inotify_add_watch(fd, ".", IN_CREATE | IN_DELETE | IN_MOVED_FROM | IN_MOVED_TO | IN_MODIFY | IN_CLOSE_WRITE);
    CHECK(wd > 0);
    int ep = epoll_create1(EPOLL_CLOEXEC);
    struct epoll_event e = {.events=EPOLLIN | EPOLLET, .data.u64=123};
    CHECK(ep >= 0 && epoll_ctl(ep,EPOLL_CTL_ADD,fd,&e) == 0);
    ready(fd,0);
    CHECK(read(fd,bytes,sizeof bytes) == -1 && errno == EAGAIN);
    int file = open("a",O_CREAT|O_RDWR|O_EXCL,0600);
    CHECK(file >= 0);
    ready(fd,1);
    int pending = 0;
    CHECK(ioctl(fd,FIONREAD,&pending) == 0 && pending == 32);
    CHECK(epoll_wait(ep,&e,1,0) == 1 && e.data.u64 == 123 && e.events == EPOLLIN);
    CHECK(epoll_wait(ep,&e,1,0) == 0);
    CHECK(read(fd,bytes,16) == -1 && errno == EINVAL);
    event(fd,wd,IN_CREATE,"a");
    ready(fd,0);
    CHECK(write(file,"x",1) == 1);
    CHECK(epoll_wait(ep,&e,1,0) == 1);
    event(fd,wd,IN_MODIFY,"a");
    CHECK(close(file)==0);
    event(fd,wd,IN_CLOSE_WRITE,"a");
    CHECK(rename("a","b")==0);
    uint32_t cookie=event(fd,wd,IN_MOVED_FROM,"a");
    CHECK(cookie && event(fd,wd,IN_MOVED_TO,"b")==cookie);
    CHECK(unlink("b")==0);
    event(fd,wd,IN_DELETE,"b");
    CHECK(inotify_rm_watch(fd,wd)==0);
    event(fd,wd,IN_IGNORED,NULL);
    CHECK(inotify_rm_watch(fd,wd)==-1 && errno==EINVAL);
    CHECK(close(ep)==0);
    file=open("reload",O_CREAT|O_WRONLY|O_EXCL,0600);
    CHECK(file>=0);
    CHECK(inotify_add_watch(fd,"reload",IN_ONLYDIR|IN_MODIFY)==-1 && errno==ENOTDIR);
    wd=inotify_add_watch(fd,"reload",IN_MODIFY|IN_ATTRIB);
    CHECK(wd>0);
    int alias=dup(fd);
    CHECK(alias>=0 && close(fd)==0);
    CHECK(inotify_rm_watch(fd,wd)==-1 && errno==EBADF);
    CHECK(fchmod(file,0640)==0);
    event(alias,wd,IN_ATTRIB,NULL);
    pid_t pid=fork();
    CHECK(pid>=0);
    if(!pid) {
        usleep(50000);
        _exit(write(file,"x",1)==1 ? 0 : 1);
    }
    struct pollfd p={.fd=alias,.events=POLLIN};
    CHECK(poll(&p,1,5000)==1 && p.revents==POLLIN);
    event(alias,wd,IN_MODIFY,NULL);
    int status;
    CHECK(waitpid(pid,&status,0)==pid && WIFEXITED(status) && WEXITSTATUS(status)==0);
    CHECK(close(file)==0);
    CHECK(inotify_rm_watch(alias,wd)==0);
    event(alias,wd,IN_IGNORED,NULL);

    // Removing the final name does not destroy the inode until the last
    // distinct open description and all its aliases have been closed.
    file=open("held",O_CREAT|O_RDWR|O_EXCL,0600);
    int other=open("held",O_RDWR);
    int copy=dup(file);
    CHECK(file>=0 && other>=0 && copy>=0);
    CHECK(link("held","link")==0);
    wd=inotify_add_watch(alias,"held",IN_DELETE_SELF|IN_MODIFY|IN_CLOSE_WRITE);
    CHECK(wd>0 && unlink("link")==0);
    ready(alias,0);
    CHECK(unlink("held")==0 && close(file)==0);
    ready(alias,0);
    CHECK(write(copy,"x",1)==1 && close(copy)==0);
    event(alias,wd,IN_MODIFY,NULL);
    event(alias,wd,IN_CLOSE_WRITE,NULL);
    ready(alias,0);
    CHECK(close(other)==0);
    event(alias,wd,IN_CLOSE_WRITE,NULL);
    event(alias,wd,IN_DELETE_SELF,NULL);
    event(alias,wd,IN_IGNORED,NULL);
    CHECK(inotify_rm_watch(alias,wd)==-1 && errno==EINVAL);
    file=open("held",O_CREAT|O_RDWR|O_EXCL,0600);
    CHECK(file>=0 && write(file,"y",1)==1 && close(file)==0 && unlink("held")==0);
    ready(alias,0);
    CHECK(close(alias)==0);
    puts("PASS inotify delayed unlink last close");
    CHECK(unlink("reload")==0 && chdir("..")==0 && rmdir(dir)==0);
    puts("PASS inotify directory reload select poll epoll");
    return 0;
}
