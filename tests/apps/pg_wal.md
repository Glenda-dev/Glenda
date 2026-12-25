# PostgreSQL 18 固定负载和断电恢复

受测产品来自 `cd8c809f1435f819f1f25625206b38439da5aa9c`，统一介质的 SHA-256 为 `cf84aac86dee6a0cffcc95aae587c6e384a545b42673fe06797762f2fa5b508c`。每个架构使用独立的 256 MiB 私有根卷，三次引导之间保留同一卷。Alpine 3.25 main 的索引由来宾内的原版 `apk verify` 核验，`apk add postgresql18` 安装官方服务端及其客户端依赖。通过客户端包文件清单核实 `/usr/libexec/postgresql18/pgbench`。数据库工具和服务端都以非 root 的 `postgres` 身份运行，使用 Unix 套接字和 peer 认证。

## 实测结果

[脱敏记录](pg_results.json)包含各次根卷摘要、事务编号和 WAL 位置。三架构都使用 PostgreSQL 18.7-r1 和 `fdatasync`，共九次引导。三次主动切断均返回 −9，另六次正常停机后 `e2fsck -fn` 均返回 0。每个架构的账户、柜员、分行和历史表合计在恢复前后均为 16,799。第 817 号事务状态为已中止，第 818 号事务状态为已提交。

| 架构 | 成功事务 | TPS | 平均毫秒 | P50 毫秒 | P95 毫秒 | 最大毫秒 | 负载期间卷刷盘成功记录 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| aarch64 | 50/50 | 31.651 | 63.190 | 52.881 | 78.253 | 288.309 | 55 |
| riscv64 | 50/50 | 34.304 | 58.302 | 45.633 | 77.959 | 302.300 | 53 |
| x86_64 | 50/50 | 32.466 | 61.603 | 48.272 | 79.157 | 299.787 | 55 |

卷刷盘列统计负载开始和结束标记之间所有 `GLENDA:FLUSH status=0`，包括数据库后台任务触发的同步。提交客户端报告成功之前，另有 WAL 验证事务对应时间段内的卷提交和刷盘成功记录。

## 负载

1. 第一次引导运行 `initdb`、创建恢复检查表并执行 `pgbench -i -s 1 -I dtgp`。核对 100,000 个账户，执行数据库检查点，正常关闭服务端和来宾，离线检查 ext4。
2. 第二次引导使用内置 TPC-B-like 事务，固定种子 9173、prepared 模式、1 个工作线程、2 个客户端、每客户端 25 笔。客户机命令为 `pgbench --random-seed=9173 -n -M prepared -j 1 -c 2 -t 25 -l --log-prefix=timings`。逐客户端核对事务编号和 50 条延迟样本。历史表行数应为 50，账户、柜员、分行的余额总和应分别等于历史表中全部 delta 之和。
3. 数据库执行 `CHECKPOINT`，记录 WAL 起点。第一个会话向检查表插入 ID 2，在未提交的事务中睡眠。另一会话确认其 `backend_xid`、活跃状态和 `PgSleep` 等待事件。随后，独立客户端插入 ID 1，返回新的事务 ID 并提交。客户端收到 `COMMIT` 后才打印确认标记。宿主读到该标记即向本次 QEMU 发送 SIGKILL，记录退出码 −9。确认后没有执行额外的客户端写入、显式同步或停机。
4. 停机后只读归档受中断的卷，解压字节流核对 SHA-256。第三次启动直接复用该卷，无宿主修复或回滚。启动服务器之前，`pg_controldata` 必须显示 `in production`。用原版 `pg_waldump` 分别读取未提交事务的 Heap INSERT 和已提交事务的 Transaction COMMIT。两个 LSN 都必须落在服务端自动恢复日志的 redo 区间内。恢复后 `pg_xact_status` 必须分别返回 `aborted`、`committed`，检查表只能有 ID 1 及其确认内容。再次核对 50 笔交易和余额，最后正常停机并离线检查 ext4。

## 复测

沿用[数据库验收准备步骤](postgres.md)，使用可访问 Alpine 官方仓库的主机。`IMAGE` 为包含 `glenda.img` 和 `boot.index` 的受测目录，`OUT` 为新的私有目录。串行运行，需给 `/tmp` 中的临时根盘预留空间。压缩卷和原始记录含来宾文件，应留在私有环境。

```sh
set -eu
umask 077
mkdir -p "$OUT"
for arch in aarch64 riscv64 x86_64
do
    python3 -B tests/apps/pg_wal.py "$arch" --image "$IMAGE" --output "$OUT/$arch"
done
python3 -B tests/apps/pg_summary.py "$OUT" --image "$IMAGE" >"$OUT/summary.json"
```

## 解释范围

使用单 CPU、2 GiB 内存的 QEMU 虚拟机，固定在宿主 CPU 28，数据库共享缓冲区为 1 MiB，最多 8 个连接，使用同步 I/O 和 mmap 动态共享内存。三个阶段都检查 `fsync=on`、`synchronous_commit=on`、`full_page_writes=on` 和 WAL 同步方式。TPS 不含初始连接时间，平均延迟取自原版工具，P50、P95 由事务日志的微秒值升序排列后取第 25、48 项。每架构一次短测，受宿主并发负载和仿真速度影响，适合确认固定工作负载能否完成，无法据此推断生产容量或架构优劣。

故障发生在已确认提交之后，模拟单台虚拟机失去运行状态。宿主继续运行，根卷在宿主临时存储上。该试验覆盖来宾重新挂载和 PostgreSQL WAL 自动恢复，未测试宿主同时掉电、硬件缓存失效或 JBD2 提交中断。后者另见[文件系统恢复试验](../alpine/recovery.py)。数据库的回滚检查针对未提交行的可见性和事务状态。
