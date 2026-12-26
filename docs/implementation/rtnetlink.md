# Linux 路由查询与地址枚举

在 Linux persona 中，BusyBox 的 `ip a`、iproute2 的 `ip -brief address`、musl 和 glibc 的 `getifaddrs` 可以通过 `AF_NETLINK` 查询网络。UnixSocket 服务在 `NETLINK_ROUTE` 上支持 `SOCK_RAW`、`SOCK_DGRAM`、自动分配端口号、单播应答、分段 dump、就绪查询及 `MSG_PEEK` 和 `MSG_TRUNC`。数据取自运行中的网络服务，和网络 ioctl、`/proc/net` 共享来源。

`RTM_GETLINK`、`RTM_GETADDR`、`RTM_GETROUTE`、`RTM_GETNEIGH` 覆盖 lo、eth0 和 IPv4 路由与邻居。查询按请求校验消息长度、对齐、序列号、属性和地址族。开启严格检查时，未知过滤条件会返回错误。当前不提供路由组播订阅、IPv6 数据面或通用路由写接口。负向测试会验证未获授权的路由写入不能改变随后读到的网络状态。UDP 错误队列另见 [IP_RECVERR](udp-errors.md)。

Debian 的 ifupdown 会在启动时对已启用的环回接口执行 `ip link set dev lo up`。仅当套接字创建者和发送者均为具备 `CAP_NET_ADMIN` 的 root、请求只包含 `IFF_UP` 且网络服务确认 lo 正在使用 `127.0.0.1/8` 时，才确认这个幂等请求。继承 root 套接字后降权也会触发权限检查。关闭 lo、修改 eth0、添加地址和路由的请求仍然返回 `EPERM`。

## 来宾验收

先准备对应架构的 Alpine 验收盘和通用启动镜像。在干净私有副本上，以签名源安装 iproute2-minimal，并对照 BusyBox、libc、ioctl 和 procfs 的结果。重放会核对镜像、基线盘、安装后数据库、探针、每条命令和串口原始记录，以及关机后文件系统检查结果。

```sh
image=target/image/glenda-alpine/release/universal
for arch in aarch64 riscv64 x86_64; do
    out="target/reports/netlink-$arch"
    python3 -B tests/apps/rtnetlink.py "$arch" --image "$image" --output "$out" --mirror tuna
    python3 -B tests/apps/rtnetlink.py "$arch" --image "$image" --output "$out" --mirror tuna --replay
done
```

没有网络时两条命令都可附加 `--busybox-only`。该模式不覆盖 iproute2 安装和执行。
