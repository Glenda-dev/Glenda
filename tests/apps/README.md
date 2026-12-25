# Alpine 应用实测

在仓库根目录运行。需要已准备好的待测架构的 `target/alpine/<arch>/system.ext4` 及其清单、动态网络探针、`target/image/glenda-alpine/release/universal/` 通用引导镜像、QEMU 和固件。宿主须能访问 Alpine 公网仓库，使用 Python 3.11 或以上、debugfs、e2fsck。将亲和性调整到可用 CPU，每次使用新的目录名。

```sh
IMAGE=target/image/glenda-alpine/release/universal
taskset -c 28 python3 -B tests/apps/run.py trial-1 --image "$IMAGE"
taskset -c 28 python3 -B tests/apps/run.py trial-x86 --arch x86_64 --image "$IMAGE"
taskset -c 28 python3 -B tests/apps/run.py sqlite-1 --arch aarch64 --apps sqlite
```

默认顺序为 aarch64、riscv64，x86_64 通过 --arch 选取。程序逐架构克隆并核对系统根卷。启动前只在副本配置 DNS 和网络探针。来宾通过 virtio-net、QEMU 用户网络及 TLS 访问 Alpine v3.25 main。使用来宾内的 apk 和原有签名密钥执行更新、索引验签、依赖解析和安装。遇到 TLS: unspecified error 时，同一 apk 命令最多尝试三次，保留失败记录。证书或签名错误直接失败。应用版本随仓库变化。curl 和 GNU Wget 分别再次获取的索引必须与首次验签的缓存副本逐字节一致，仓库轮换也可能导致该项失败。

- jq 对订单数据求和并查找数量最大的记录。
- bzip2 压缩订单，检查归档并解压比对。
- SQLite 提交两行、回滚删除，核对聚合结果和完整性。
- curl 和 GNU Wget 各自通过 HTTPS 下载同一架构的索引并核对 SHA-256。
- Lua 5.5 从磁盘读取订单并计算总数。
- Git 本地提交订单文件，读取 HEAD 内容并检查对象库。

每次引导均检查应用输出、命令状态和正常关机。关机后执行只读文件系统检查，核对 apk 数据库中的架构与版本、程序 ELF 架构与 musl 路径、数据文件。第二次引导复用同一写层，不再安装或写入初始订单。

`target/apps-work/<目录名>/<架构>/` 内保留私有根卷、启动参数、串口、逐命令返回值、卷检查和 `report.json`。这些文件仅供本地诊断，根卷含测试账户。报告中 enosys 按启动阶段与系统调用号统计，应用若自行回退成功仍须查看该字段。测试结论仅覆盖实际执行的操作。

## 实测范围

G4 通用镜像 SHA-256 为 `e2523c9390fcdce38c6c13df05cfb30207d858672bf66fa03598d1ef70e6a3bd`。下表每项通过都包含首次安装和独立重启复验。AMD64 使用 G8 通用镜像，SHA-256 为 `c9ee3ace14c016a902b848952d48030ae72d7331d31045851cd13afa4ad67afe`。这六次启动都未记录 ENOSYS。原始目录 `target/apps-work/g8xapp/x86_64`、 `target/apps-work/g4-retry/aarch64`、`target/apps-work/g4-full/riscv64` 仅在测量宿主上保留。

| Alpine main 包 | 实测版本 | ARM64 G4 | RV64 G4 | AMD64 G8 |
|---|---|---|---|---|
| jq | 1.8.2-r0 | 通过 | 通过 | 通过 |
| bzip2 | 1.0.8-r6 | 通过 | 通过 | 通过 |
| sqlite | 3.54.1-r1 | 通过 | 通过 | 通过 |
| curl | 8.24.0-r0 | 通过 | 通过 | 通过 |
| git | 2.56.1-r0 | 通过 | 通过 | 通过 |
| wget | 1.25.0-r3 | 通过 | 通过 | 通过 |
| lua5.5 | 5.5.1-r0 | 通过 | 通过 | 通过 |

早期 half-trial 介质缺少 eventfd2，curl 返回 27。G4 已实现并授权所需接口。首次 ARM64 上的单次 Wget 请求返回 4，改为最多三次请求后从全新卷完整重跑。同一公网仓库的可用性会波动。G7 的 ARM64 复测通过，RV64 曾在拉取依赖和 bzip2 时遇到 TLS 错误，未计入上表。

## 事件与进程接口

使用已授权 UnixFiles 34–40 和相应进程调用的构建，并准备待测架构的 probe-sysroot、Clang 和 LLD。以下用例将动态 musl 测试程序预置到独立根卷副本，检查非阻塞事件计数器、超时、子进程写入唤醒、64 位用户数据和管道边沿重置。另检查 pidfd、waitid、WNOWAIT、wait4、子任务计时与 clone 的 PID 文件描述符。AMD64 额外检查 TLS、stat、信号返回和 XMM。与上面的 apk 用例分开计数。

```sh
taskset -c 28 python3 -B tests/apps/events.py event1 --image "$IMAGE"
taskset -c 28 python3 -B tests/apps/events.py event2 --image "$IMAGE" --arch x86_64
taskset -c 28 python3 -B tests/apps/run.py curl-1 --image "$IMAGE" --apps curl
```
