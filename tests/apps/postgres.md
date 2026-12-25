# Alpine PostgreSQL 18 动态来宾验收

固定负载的事务延时和强制停机后的恢复结果见 [pgbench 与 WAL 恢复](pg_wal.md)。

[本轮脱敏结果](postgres-results.json)涵盖同一 G28 镜像上的 18 次独立引导。18 次停机后的卷检查均返回 0。12 次数据库引导开启了全量系统调用跟踪，未观察到返回 `ENOSYS` 的系统调用。

| 架构 | Alpine 包 | 共享内存与 futex | 范围写回 | peer 首次与重启计数 | SCRAM 首次与重启计数 |
| --- | --- | --- | --- | --- | --- |
| aarch64 | postgresql18 18.7-r1 | 通过 | 通过 | 3、3 | 3、3 |
| riscv64 | postgresql18 18.7-r1 | 通过 | 通过 | 3、3 | 3、3 |
| x86_64 | postgresql18 18.7-r1 | 通过 | 通过 | 3、3 | 3、3 |

每个架构使用两张独立的 Alpine 私有根盘验证数据库。每张盘从未安装 PostgreSQL 的原始卷派生。通过来宾 virtio-net 更新 Alpine 3.25 main 官方索引，检查索引签名，由原版 `apk add postgresql18` 安装服务端和客户端。两轮登录都检查当前用户是非 root 的 `postgres`，且由该身份启动服务端和 `psql`。

- `local` 只监听 Unix 套接字，使用 `peer` 获取调用方身份。独立的 `unixpath` 探针覆盖 ext4 和 tmpfs 上的绑定、权限、重命名、对端凭据、删除后重绑、旧连接以及按符号链接发送数据报。
- `tcp` 只监听来宾 `127.0.0.1:5432`，使用 SCRAM-SHA-256。口令在来宾中随机生成，通过权限受限的文件提供给 `initdb` 和客户端。缺少口令的连接必须失败，成功的 SQL 会话必须确认客户端和服务端都是回环地址。没有宿主端口转发。测试后移除口令文件并销毁临时根盘。
- 两种连接都验证回滚，然后让一个会话持有行锁，第二个会话更新同一行，第三个会话从 `pg_stat_activity` 核对第二个会话正在等待锁。两个事务提交后计数应为 3。执行 `CHECKPOINT`，请求快速停机并等待退出。在下一次引导前核对根盘摘要，重启数据库前核对 `pg_control` 摘要，重新认证并查询计数。每次来宾关机后执行 `e2fsck -fn`。

## 复测

先按 [Alpine 验收](../alpine/) 的流程准备三架构原始系统卷和动态 musl 探针工具链。在仓库根目录设置 `IMAGE` 指向含 `glenda.img` 与 `boot.index` 的统一介质目录，`OUT` 指向新的私有目录。需要访问 Alpine 官方仓库，按单机串行执行。

```sh
umask 077
set -eu
mkdir -p "$OUT"
for arch in aarch64 riscv64 x86_64
do
    python3 -B tests/apps/smaps.py "$arch" --image "$IMAGE" --output "$OUT/$arch-shm" --shm
    python3 -B tests/apps/smaps.py "$arch" --image "$IMAGE" --output "$OUT/$arch-sync" --sync-range
    python3 -B tests/apps/postgres.py "$arch" --image "$IMAGE" --output "$OUT/$arch-local" --trace
    python3 -B tests/apps/postgres.py "$arch" --image "$IMAGE" --output "$OUT/$arch-tcp" --trace --tcp
done
python3 -B tests/apps/test_postgres_summary.py
python3 -B tests/apps/postgres_summary.py "$OUT" --image "$IMAGE" >"$OUT/summary.json"
```

四个入口在每个架构产生六次引导。两次独立启动分别验证 SysV 与匿名共享内存、文件范围写回。两项数据库试验各启动两次，安装阶段包含 `signalfd` 和父线程退出信号探针。重复出现的子项不增加引导次数。每个入口的原始串口、命令、输入位置和卷检查记录应保留在私有目录。汇总只导出架构、版本、摘要和校验结果。重新生成摘要时逐次核对正常退出、唯一串口摘要、停机卷摘要和文件系统五轮检查，拒绝日志截断、架构不符或额外警告。

## 适用范围

验收使用 2 GiB 内存和 256 MiB 系统卷，配置 8 个连接、1 MiB 共享缓冲区、1 个工作进程上限、同步 I/O、关闭大页，动态共享内存选择 `mmap`。保留数据库的磁盘同步和身份验证。这里只检查正常停机和重新引导，未模拟断电或测量吞吐量。

共享 futex 以底层共享页的非回绕租约和页内字偏移匹配。探针覆盖跨进程不同虚拟地址、私有标志隔离、位掩码、重排、信号取消、超时与同址重新映射。共享与私有之间的混合重排返回 `EOPNOTSUPP`。

共享内存实现支持至多 32 个 SysV 段，每段最多 8 MiB，每地址空间最多 32 个附加。支持 `IPC_STAT`、`IPC_RMID`、只读附加与完整解除附加。范围写回在当前地址空间按文件页选择重叠的脏映射。对于磁盘文件，含 WRITE 的请求同步执行一次全卷检查点。等待标志没有额外的异步队列需要排空。独立探针在指定输出标记之间核对三次实际检查点，并在停机后读回整个测试文件。

## 复核边界

本轮统一介质来自产品提交 `cd8c809f1435f819f1f25625206b38439da5aa9c`，`glenda.img` 的 SHA-256 为 `cf84aac86dee6a0cffcc95aae587c6e384a545b42673fe06797762f2fa5b508c`。测试入口和探针取自 `f7abde293fc269b68929cb864311f655609717db`，其中共享内存探针加入了信号处理函数第一次系统调用即唤醒同一地址的取消反例。该测试提交晚于介质构建，未改变受测镜像。私有记录目录名带有 `g28-` 前缀，回放时可加 `--prefix g28-`。不同镜像的早期结果不计入本轮。

早期镜像 G26 在 ARM64 PostgreSQL 建表阶段出现后端等待。两进程虽共享底层页，原唤醒逻辑却只在同一地址空间查找。旧测试已手动中断并保留失败记录。修复后，另一次取消反例发现，信号中断时等待地址已经清零，而系统调用号仍可能在下一次陷入前保持原值。最终镜像在唤醒时同时排除已清零的等待地址。

汇总中的 `observed_wake_pairs` 只统计 PostgreSQL 脚本命令区间内的一类轨迹。一个任务槽先阻塞于 futex，另一个槽随后对同一虚拟地址成功唤醒至少一项，前一个槽再从普通等待返回 0。锁竞争受实际调度影响，该数值可为 0。不同虚拟地址映射同一页的唤醒另由共享内存探针核对。应用并发判据仍为数据库实际观察到的锁等待以及回滚和最终读回结果。

启动期间 `pg_isready` 以 1 秒超时轮询，服务日志可见单个探测连接在数据库尚未就绪时失败或断开。这些连接不计入成功会话。回放要求服务就绪、无特权身份、认证类型、真实 SQL 结果、正常停机日志和完整的两次引导链。
