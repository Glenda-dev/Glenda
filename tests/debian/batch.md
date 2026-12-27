# Debian 并发应用回归

使用有 Python 3 和 SQLite CLI 的 Debian 256 MiB 服务卷或 512 MiB 便携卷。每轮单独创建可写副本，QEMU 配置 2048 MiB 内存，只在来宾内访问 IPv4 回环。运行需要带 CPU_DRAIN 与 CPU_OVERLAP 记录的 Linux ESP 目录，其中包含 glenda.img 和 boot.index。

```sh
disk=target/debian/services/x86_64/system.ext4
image=target/image/glenda-alpine/release/universal
for n in 1 4 2 8; do
    set -- x86_64 --cpus "$n" --image "$image" --disk "$disk" --output "target/batch-$n"
    python3 -B tests/debian/batch.py "$@" || exit 1
    python3 -B tests/debian/batch.py "$@" --replay || exit 1
done
```

其他架构可换用相应的 target/debian/portable/ARCH/system.ext4 和架构名。回放复核镜像、原始卷和探针摘要，解析启动记录、命令边界、退出码、串口原始数据、文件系统检查和逐核回执，重新计算并逐项比对 report.json。

每批总工作量固定，与分配的 CPU 数量无关。

1. Python 同时启动四对 TCP 客户端和服务器线程。客户端在屏障后计时休眠 2 ms，每个连接往返 8 个 4096 字节的报文。逐包校验序号和全部内容。服务端写入独立文件，执行 fsync 和原子替换。主线程重新打开文件并逐字节复核。
2. 线程全部结束后，父进程用 fork 和 exec 启动四个 SQLite 进程，逐个 waitpid。每个进程向独立新库写入 64 行 512 字节 BLOB，执行 FULL 同步事务、查询行数与总和并通过 integrity_check。写不同库避免把锁冲突计入默认工作量。

单次启动先预热一批，再测三批。来宾单调时钟计入线程或进程创建、工作及收尾。吞吐量为三批除以这三批的总耗时，排除启动、预热和最后的系统 sync。报告保留四次休眠的实际时长，任何提前结束均失败。boot_overlap 和 boot_received 覆盖整次启动。QEMU 调度和宿主负载会改变测量值，此短测用于兼容性回归，不能据此推断物理机速度或尾延迟。
