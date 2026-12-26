"""Port build probes and Unix platform selection without touching HTTP code."""
from pathlib import Path
import sys

root=Path(sys.argv[1])
def edit(name,before,after):
    path=root/name
    data=path.read_text()
    if data.count(before)!=1:
        raise ValueError((name,before))
    path.write_text(data.replace(before,after))

edit("auto/configure","NGX_MACHINE=i386","NGX_MACHINE="+sys.argv[2])
edit("auto/cc/name","ngx_feature_run=yes","ngx_feature_run=no")
edit("auto/feature",'case "$ngx_feature_run" in','''case "$ngx_feature_run" in
        yes|bug|value)
            echo " target execution pending (disabled)"
            ngx_found=no
        ;;''')
edit("auto/types/sizeof",'printf("%d", (int) sizeof($ngx_type));','''extern unsigned char glenda_size[sizeof($ngx_type)];
    return glenda_size[0];''')
edit("auto/types/sizeof",'int main(void) {','unsigned char glenda_size[sizeof($ngx_type)];\nint main(void) {')
edit("auto/types/sizeof",'ngx_size=`$NGX_AUTOTEST`',"""ngx_size=$(llvm-nm -S --radix=d "$NGX_AUTOTEST" | awk '$4=="glenda_size" {print $2+0}')""")
edit("auto/endianness",'if $NGX_AUTOTEST >/dev/null 2>&1; then',"""if readelf -h "$NGX_AUTOTEST" | grep -q 'little endian'; then""")
edit("auto/os/conf",'    Linux:*)','''    Glenda:*)
        . auto/os/glenda
    ;;

    Linux:*)''')
(root/"auto/os/glenda").write_text("""
CORE_INCS="$UNIX_INCS"
CORE_DEPS="$UNIX_DEPS $POSIX_DEPS"
CORE_SRCS="$UNIX_SRCS $EPOLL_SRCS src/os/unix/ngx_linux_sendfile_chain.c"
EVENT_MODULES="$EVENT_MODULES $EPOLL_MODULE"
EVENT_FOUND=YES
CC_AUX_FLAGS="$CC_AUX_FLAGS -D_GNU_SOURCE"
have=NGX_GLENDA . auto/have_headers
# Build requirements checked by compiling and linking the target. These
# select the code paths under test. They make no claim of runtime success.
for required in NGX_HAVE_EPOLL NGX_HAVE_EPOLLRDHUP NGX_HAVE_CLEAR_EVENT NGX_HAVE_EVENTFD NGX_HAVE_SYS_EVENTFD_H \
    NGX_HAVE_SENDFILE NGX_HAVE_SENDFILE64 NGX_HAVE_MAP_ANON \
    NGX_HAVE_GCC_ATOMIC NGX_HAVE_C99_VARIADIC_MACROS
do
    have=$required . auto/have
done
""")
edit("src/os/unix/ngx_posix_config.h","#if (NGX_HPUX)\n#define _XOPEN_SOURCE","""#if (NGX_GLENDA)
#define _GNU_SOURCE 1
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/sendfile.h>
#endif

#if (NGX_HPUX)
#define _XOPEN_SOURCE""")
edit("src/os/unix/ngx_os.h","#elif (NGX_LINUX)","#elif (NGX_LINUX || NGX_GLENDA)")
edit("src/os/unix/ngx_posix_init.c","    ngx_writev_chain,\n    0","""#if (NGX_GLENDA)
    ngx_linux_sendfile_chain,
    NGX_IO_SENDFILE
#else
    ngx_writev_chain,
    0
#endif""")
# Use the native short thread number in upstream debug logs. pthread_t is a
# private TLS address and cannot identify the actor across slot reuse.
edit("src/os/unix/ngx_thread_id.c", "#if (NGX_LINUX)", """#if (NGX_GLENDA)
ngx_tid_t
ngx_thread_tid(void)
{
    return (ngx_tid_t) gettid();
}
#elif (NGX_LINUX)""")
