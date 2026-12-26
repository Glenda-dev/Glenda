// C ABI regression for the fixed-arity cancellation path used by open().
#include <fcntl.h>
#include <unistd.h>

int main(void) {
    int fd = open("/etc/issue", O_RDONLY);
    if (fd < 0) return 41;
    char text[5];
    if (read(fd, text, sizeof text) != sizeof text || close(fd)) return 42;
    return write(1, text, sizeof text) == sizeof text ? 0 : 43;
}
