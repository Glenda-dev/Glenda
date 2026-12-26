# IPv4 UDP 本地错误队列

Debian 13 的 glibc 解析器会在发起 DNS 查询前请求 `setsockopt(fd, SOL_IP, IP_RECVERR, &one, 4)`。该选项默认为 0。开启后，同一 UDP socket 的发送操作仍同步报告错误，并将网络服务已报告的 `EMSGSIZE` 或 `ENETUNREACH` 及其目的地址写入独立的错误队列。每个 socket 最多保存八条，满时保留已有记录。关闭该选项会丢弃未取走的记录。

队列非空时 `poll` 报告 `POLLERR`。用 `recvmsg(MSG_ERRQUEUE)` 依次取回本地错误，空队列立即返回 `EAGAIN`。控制消息为 `SOL_IP/IP_RECVERR`，包含 `sock_extended_err`，来源为 `SO_EE_ORIGIN_LOCAL`。消息没有数据载荷，接收端可以通过 `msg_name` 读取目的地址。未提供足够的控制空间时设置 `MSG_CTRUNC`。本地发送失败没有远端出错者，offender 地址族为 `AF_UNSPEC`。当前网络服务未传递异步 ICMP 差错或路径 MTU，不能用此接口推断远端 ICMP 响应或可达性。

```sh
go test -count=1 ./services/unix/unix-socket/guest
go test -count=1 -tags glendaguest ./services/persona/linux/guest
```
