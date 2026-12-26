# Alpine 应用实测

在 [b7b50b5 的三架构复核](apps-replay.md)中，jq、Lua、bzip2、SQLite、Git、curl 和 wget 经 apk 安装并通过同盘重启。回放器逐条核验 237 条命令、21 份动态 ELF 和三个最终卷。

[PostgreSQL 18](postgres.md) 和 [Valkey](valkey.md) 使用独立的服务端验收流程，包含安装、工作负载和同盘重启。PostgreSQL 的 18 次引导还覆盖共享内存、范围写回、Unix 对端凭据、回环 SCRAM、真实行锁等待与事务回滚。

[pgbench 与 WAL 恢复](pg_wal.md)另用九次引导验证了固定交易负载下的提交、来宾突然停机和数据库重放。

[Git 经 OpenSSH 访问来宾](git_ssh.md)涵盖完整推送、克隆、抓取、认证失败与重启后读回。三种架构都使用原版 Alpine Git 和 OpenSSH。

[GNU tar 与 pigz](archive.md)使用 Alpine 官方软件包并行压缩和跨重启恢复。检查二进制内容、权限、时间戳、链接和截断归档拒绝。

[调度查询](sched_query.md)用 Alpine 的 `chrt` 和动态 musl 程序检查线程策略、轮换周期和优先级范围。

在仓库根目录运行。需要已准备好的待测架构的 `target/alpine/<arch>/system.ext4` 及其清单、动态网络探针、`target/image/glenda-alpine/release/universal/` 通用引导镜像、QEMU 和固件。宿主须能访问 Alpine 公网仓库，使用 Python 3.11 或以上、debugfs、e2fsck。将亲和性调整到可用 CPU，每次使用新的目录名。

```sh
IMAGE=target/image/glenda-alpine/release/universal
taskset -c 28 python3 -B tests/apps/run.py trial-1 --image "$IMAGE"
taskset -c 28 python3 -B tests/apps/run.py trial-all --arch aarch64 riscv64 x86_64 --image "$IMAGE"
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

三架构使用同一份 G10 通用镜像，SHA-256 为 `ed948f6883215a8eab9b55359db71e60f5d5212ff4f535ba8479a8b36c20263d`。每项通过都包含首次安装和独立重启复验。六次引导共执行 42 项应用检查，未记录 ENOSYS，apk 命令均未触发重试。测量宿主在 `target/apps-work/apps10/<架构>/report.json` 中保留结果。

[精简结果](results.json) 同时列出 G10 应用和 G12 的动态 ABI、[SSH](../ssh/README.md) 检查。G12 在三个架构上均通过 execveat 等动态探针和 SSH 检查。清单仅收录版本、判据、引导镜像和报告摘要。持有测量宿主原始记录时，从仓库根目录运行以下命令可核对九份报告。重新执行测试时会生成新的随机数、密钥和磁盘摘要，报告哈希仅适用于本批次。

```sh
python3 - <<'PYTHON'
from pathlib import Path
from hashlib import sha256
import json
for name, expected in json.loads(Path("tests/apps/results.json").read_text())["report_sha256"].items():
    report = Path("target/apps-work") / name
    assert sha256(report.read_bytes()).hexdigest() == expected, name
PYTHON
```

| Alpine main 包 | 实测版本 | ARM64 | RV64 | AMD64 |
|---|---|---|---|---|
| jq | 1.8.2-r0 | 通过 | 通过 | 通过 |
| bzip2 | 1.0.8-r6 | 通过 | 通过 | 通过 |
| sqlite | 3.54.1-r1 | 通过 | 通过 | 通过 |
| curl | 8.24.0-r0 | 通过 | 通过 | 通过 |
| git | 2.56.1-r0 | 通过 | 通过 | 通过 |
| wget | 1.25.0-r3 | 通过 | 通过 | 通过 |
| lua5.5 | 5.5.1-r0 | 通过 | 通过 | 通过 |

早期 half-trial 介质缺少 eventfd2，curl 返回 27。G4 已实现并授权所需接口。首次 ARM64 上的单次 Wget 请求返回 4，改为最多三次请求后从全新卷完整重跑。同一公网仓库的可用性会波动。G7 的 ARM64 复测通过，RV64 曾在拉取依赖和 bzip2 时遇到 TLS 错误，未计入上表。

## 进程的 dumpable 状态

OpenSSH 的外部 sftp-server 在 ARM64 上调用 `PR_SET_DUMPABLE(0)` 时曾收到 EINVAL 并退出。当前 Linux persona 将 `PR_GET_DUMPABLE` 和 `PR_SET_DUMPABLE` 交给 UnixProcess。只有 persona 获得树内方法 23 的权限。进程组内共享地址空间的线程读取同一状态，普通 fork 复制一份。有效 UID 或 GID 改变时清除此状态。普通可读映像的 exec 成功后按真实与有效身份重新设置。任一被执行文件或解释器不可读时保持关闭。此配置没有 core 文件生成、ptrace 或完整的 Linux 能力模型。

[动态 musl 探针](dumpable.c)在三个架构各验证了线程与 fork、失败和成功的 exec、凭据变化、仅执行映像、三种非法参数，以及同一非特权身份能否按目标状态访问测试进程自己的 environ 和 exe 路径。测试只检查能否打开 environ，没有读取其中的内容。初次构建漏更新资源服务的权限表，绑定被拒，内核回收了本次启动。修正后使用统一镜像 `df9223a71f15` 完成[三架构回放](dumpable-results.json)。另在宿主运行不涉及用户切换的公共子集。

```sh
set -eu
OUT=$(mktemp -d)
cc -Wall -Wextra -Werror -O2 -pthread tests/apps/dumpable.c -o "$OUT/native"
"$OUT/native"
for arch in aarch64 riscv64 x86_64; do
    python3 -B tests/apps/dumpable.py "$arch" --image "$IMAGE" --output "$OUT/$arch"
    python3 -B tests/apps/dumpable.py "$arch" --image "$IMAGE" --output "$OUT/$arch" --replay
done
```

## 四架构 statx 与挂载身份

[posix_probe.py](posix_probe.py) 使用每个架构的 Alpine 动态 musl 工具链构建 [statx.c](statx.c)，在临时根卷中串行运行。它还复验 OFD 锁、页锁、进程名、优先级和 FIFO。预先准备好各架构的 Alpine 根卷、探针及其 sysroot 和包含四个启动项的通用镜像。下列测试不需要在线安装软件包。

```sh
python3 -B tests/apps/test_posix_probe.py
python3 -B tests/apps/posix_probe.py --image target/image/glenda-alpine/release/universal \
    --output target/apps-work/posix-1 x86_64 loongarch64 aarch64 riscv64
```

每次使用新的输出目录。探针通过 libc 和原始系统调用核对 `statx`、`stat`、`fstat`、`fstatat`，覆盖相对路径、符号链接、`AT_EMPTY_PATH` 的空串及空指针和非法标志。请求 `0x5109` 时，普通文件返回唯一挂载 ID，普通 ID 与唯一 ID 的掩码不能同时置位。管道、eventfd 和匿名套接字均不得声称拥有命名空间中的挂载身份。

探针对照 `/proc/self/mountinfo` 检查设备号、普通挂载 ID 和挂载根属性。它将 tmpfs 挂载到 `/tmp`，核对只读重挂载保留唯一 ID、卸载后再次挂载分配新 ID。非递归绑定根目录时，绑定点与原挂载共用设备号，但拥有独立身份，解绑后再绑定的唯一 ID 也应变化。仅在可丢弃的来宾副本中执行此程序。

每个架构的 `boot/commands.jsonl` 保留命令、退出码和输出。驱动要求标志、路径、tmpfs、绑定、匿名描述符五个阶段和最终成功标记各出现一次且顺序正确。来宾关机后，驱动用 `e2fsck -fn` 复查临时卷，然后删除副本。

四架构复验使用 SHA-256 为 `1b1bdf40c5dc95b3069d996146215c4b89d6f10865f3ec7779023ecc2f8567c6` 的同一份镜像。x86_64、LoongArch64、ARM64 和 RV64 均通过五个 statx 阶段及其余 POSIX 探针，16 条命令的退出码均为零，四份工作卷均通过关机后的只读检查。

## 事件与进程接口

使用已授权 UnixFiles 34–40 和相应进程调用的构建，并准备待测架构的 probe-sysroot、Clang 和 LLD。以下用例将动态 musl 测试程序预置到独立根卷副本，检查非阻塞事件计数器、超时、子进程写入唤醒、64 位用户数据和管道边沿重置。另检查 pidfd、waitid、WNOWAIT、wait4、子任务计时与 clone 的 PID 文件描述符。AMD64 额外检查 TLS、stat、信号返回和 XMM。具备 execveat 的新构建另加 `--execveat`，检查目录描述符、空路径、重命名后的可执行文件、符号链接、脚本、CLOEXEC 和 AT_EXECFN。与上面的 apk 用例分开计数。

```sh
taskset -c 28 python3 -B tests/apps/events.py event1 --image "$IMAGE"
taskset -c 28 python3 -B tests/apps/events.py event2 --image "$IMAGE" --arch aarch64 riscv64 x86_64 --execveat
taskset -c 28 python3 -B tests/apps/run.py curl-1 --image "$IMAGE" --apps curl
```

## 进程根与调用过滤

具备 UnixFiles.29 和 seccomp 支持的构建可以运行下面的扩展回归。报告单独标记每个启用的探针及其 SHA-256，G10 和 G12 的历史证据不包含这些新增项目。

```sh
python3 -B tests/apps/events.py isolation1 --image "$IMAGE" --work /tmp/glenda-apps \
    --arch aarch64 riscv64 x86_64 --execveat --chroot --seccomp
```

- `--chroot` 在私有写层创建一个 ext4 子目录并复制真实 musl 装载器。探针验证权限拒绝不修改原视图、绝对与相对链接从新根解析、目录描述符和 cwd 不能越过新根、子进程能在新根内重新执行动态程序。新根只接受主 ext4 物理目录。已有文件描述符不会自动关闭，目录路径在每次使用时检查归属。切换根后若原 cwd 在外，需要先执行 `chdir("/")`。此限制比 Linux 的传统 chroot 更严格。
- `--seccomp` 通过 prctl 和 seccomp 两个入口安装 classic BPF。验证对齐、长度、跳转、临时存储和操作码的负例还可用 `go test ./services/persona/linux/guest -run Filter` 独立执行。来宾检查原始系统调用号、audit 架构值、64 位参数、过滤优先级、线程同步、继承、错误码和 SIGSYS。
- 当前过滤器池最多保有 32 个不可变节点，每段最多 4096 条指令。单条调用链累计不超过 32768 条，每个已有过滤器另计四条。支持 SET_MODE_FILTER 的零标志和 TSYNC。未提供 strict 模式、跟踪器或用户通知监听器。无监听器的通知动作及无跟踪器的 TRACE 返回 ENOSYS，未知返回动作终止进程。过滤器不会改变宿主权限。

## Unix 流套接字的描述符传递

在上述命令后追加 `--rights` 可运行动态 musl 探针。G15 的[三架构结果](openssh-results.json)同时覆盖该探针和[原版 OpenSSH 登录](../ssh/README.md)。每次 SCM_RIGHTS 消息支持一个描述符及非空数据，每条接收流最多排队 16 个描述符。允许普通文件、管道和 PTY，拒绝目录及套接字。

探针检查普通数据和辅助数据顺序、MSG_PEEK、MSG_CMSG_CLOEXEC、MSG_CTRUNC、跨进程共享文件偏移，以及普通读取、复制失败、关闭读端或关闭套接字时能否释放最后一个管道写端。宿主可另运行 `go test -race ./tests/guestfiles -run TestStreamRights` 检查队列满时返回 ENOBUFS、无效发送无副作用以及逐条消耗时的引用释放。

## Python 3 与 nginx 的并发 HTTP

[逐次结果](web-results.json)按镜像 SHA-256 区分构建。测试使用单台 2048 MiB 虚拟机，根卷为 /tmp 内的独立 256 MiB ext4 克隆。通过来宾 apk 获取并验证 Alpine v3.25 main 的官方索引及软件包。每次正常退机后执行只读 `e2fsck -fn`，重启时核对写层摘要。HTTP 客户端、服务端和回环网络均在 Glenda 来宾中运行，未转发任何宿主端口。

- 公共 G15 镜像（提交 `579367eae30652581a6973af295289b0d976ff8d`）的 aarch64、riscv64、x86_64 均通过 Python 3.14.11-r0。四个客户端线程同步发起请求，四个 ThreadingHTTPServer 处理线程全部到达第二道屏障后，分别向 SQLite 写入输入和平方值。测试逐一核对 HTTP 200 及响应正文、事务回滚、四条有序记录与完整性检查，重启后重新打开同一数据库复核。各架构的两次卷检查都通过。
- G15 的 ARM64 nginx 在创建工作进程时因 FIOASYNC 返回 EFAULT 而无法提供服务。含异步通知的 ARM64 本地构建（摘要前缀 `3c0fe7724422`）在首启和重启均通过 nginx 1.30.9-r0。保留 master 与降权 worker，使用一个 worker，显式指定进程号文件、日志和站点文件。每轮并发启动四个 BusyBox wget 进程，逐一检查退出码、响应文件与访问日志中的唯一 HTTP 200 记录，然后请求 nginx 正常退出。两轮均观测到 io_setup 返回 ENOSYS（ARM64 系统调用号 0）、PR_SET_DUMPABLE 返回 EINVAL。这些调用仍不受支持，测试覆盖常规静态 HTTP。
- `--sigio` 单独验证 AF_UNIX 已连接流套接字。F_SETOWN 限当前 PID 或清除，FIOASYNC 和 O_ASYNC 在共享打开描述上生效。检查错误指针、组目标拒绝、跨 fork 写入和禁用通知。宿主另测旧身份权限失效、槽位复用、关闭及授权范围。

从仓库根目录运行，先按本文准备好各架构根卷与网络探针。IMAGE 指向待测镜像目录。NGINX_IMAGE 需要含 UnixProcess.20、UnixFiles.58 和对应角色授权。私有日志仅保留在 OUT，汇总器校验报告、启动记录、工作负载标记与卷检查记录后输出脱敏数据。

```sh
set -eu
umask 077
OUT=$(mktemp -d)
for arch in aarch64 riscv64 x86_64; do
    python3 -B tests/apps/web.py "$arch" --image "$IMAGE" --apps python3 --output "$OUT/$arch"
done
python3 -B tests/apps/web.py aarch64 --image "$NGINX_IMAGE" --apps nginx --trace --output "$OUT/nginx"
python3 -B tests/apps/events.py async1 --image "$NGINX_IMAGE" --arch aarch64 --work "$OUT" --rights --sigio
python3 -B tests/apps/web_summary.py "$OUT/aarch64" "$OUT/riscv64" "$OUT/x86_64" "$OUT/nginx"
```

### nginx 静态文件、Range 与条件请求

[三架构的六次启动](nginx-static-results.json)使用 `b7b50b5` 的受验镜像 `79d2a107887e`。每个架构都由来宾 apk 安装 Python 3.14.11-r0 和 nginx 1.30.9-r0。安装后和同盘重启后，[两个交替读取的客户端](nginx_static.py)在回环接口上下载 262,181 字节文件和从偏移 4093 到 131079 的区间。以 2039 字节为单位逐块核对数据和 EOF，并核对 ETag、Content-Length、Content-Range、状态码和访问日志。第三次 GET 携带相同的 ETag，必须收到无正文的 304。

每次引导均在该命令的系统调用跟踪内观察到 9–11 次成功的 `sendfile`，合计 389,168 字节，以及 4–6 次 EAGAIN。计数排除了写到标准输出的调用。此镜像的 `io_setup` 返回 ENOSYS，nginx 仍能使用事件循环与 sendfile 提供服务。该测试不计吞吐量。初次试跑时修改了宿主回放模块，已启动的 ARM64 进程在第一阶段结束时无法导入新增函数，随后固定代码并从全新目录重跑了整组。

可在下文的整体验证和回放命令上都加 `--nginx-static`，也可单独检查。

```sh
set -eu
OUT=$(mktemp -d)
for arch in aarch64 riscv64 x86_64; do
    python3 -B tests/apps/web.py "$arch" --image "$IMAGE" --apps python3 nginx \
        --trace --nginx-static --output "$OUT/$arch"
done
python3 -B tests/apps/web_summary.py "$OUT/aarch64" "$OUT/riscv64" "$OUT/x86_64"
```

### nginx 文件 AIO

[文件 AIO 回归](aio.md)在三种架构分别验证了 Linux 原始接口，以及原厂 nginx 的 sendfile 和 AIO 响应。每轮用完整请求和非对齐范围请求核对 389,168 字节，并检查 worker 退出后回收的完成队列。

## Node.js 的执行模式与计数器

Node.js 26.15.1-r0 的测试启动同一进程内的回环 HTTP 服务器，使用四个独立连接并发请求不同路径，逐个核对状态码和响应正文，关闭服务器并检查进程正常退出。复核时使用原版 Alpine 包和显式 `--jitless`。成功摘要中的 `node_mode` 记录执行模式。

```sh
python3 -B tests/apps/web.py riscv64 --image "$IMAGE" --apps nodejs --jitless --trace --output "$OUT/node-rv"
python3 -B tests/apps/web.py x86_64 --image "$IMAGE" --apps nodejs --jitless --trace --output "$OUT/node-amd"
python3 -B tests/apps/web.py aarch64 --image "$COUNTER_IMAGE" --apps nodejs --jitless --trace --output "$OUT/node-arm"
python3 -B tests/apps/events.py clock1 --image "$COUNTER_IMAGE" --arch aarch64 --work "$OUT" --counter
python3 -B tests/apps/web_summary.py "$OUT/aarch64" "$OUT/riscv64" "$OUT/x86_64" "$OUT/nginx" \
    "$OUT/node-amd" "$OUT/node-arm" "$OUT/node-rv"
```

- x86_64 和 riscv64 使用 G15。ARM64 的 G15 在四次 HTTP 校验完成后读取 CNTVCT_EL0 触发 SIGILL，退出 132。ARM64 新构建（摘要前缀 `1185637a0f9b`）通过 arm-sysregs 配置 CNTKCTL_EL1，允许用户态读取虚拟计数器。独立动态 musl 探针读取频率与递增值，再以三个子进程分别读取物理计数器和两个定时器控制寄存器，确认均收到 SIGILL。三个架构均在首启与重启完成测试，共校验 24 个 HTTP 响应。跟踪还记录了 capget、io_uring_setup 以及部分轮次的 sched_getparam 返回 ENOSYS。
- 去掉 `--jitless` 并使用新的输出目录可复测默认模式。上述 ARM64 新构建在完整跟踪中记录到事件 1016 的权限参数为 7，紧接着同一任务对同一地址和长度的 mprotect（226）返回 EINVAL。V8 请求将内存同时标为可读、可写、可执行，内核依据 W^X 拒绝。V8 的 errno 断言失败，进程退出 132，卷检查通过。默认模式这次失败未计入成功摘要。仅完整跟踪会记录 1016，普通启动保持原来的跟踪范围。

## 同一镜像的三架构复核

[b7b50b5 的复核](../../docs/implementation/acceptance/b7b50b5aadeb/web.json)使用镜像 `65c9cf30ad96`，在三个架构上分别验证了 Python 3.14.11、nginx 1.30.9、Node.js 26.15.1 的 `--jitless` 模式、OpenSSH 10.6_p2 和动态 ABI。HTTP 工作负载在安装后和同盘重启后均通过。OpenSSH 每架构各有四次独立会话，核验传输、合并日志、终端、退出状态和权限分离。跟踪中的 ENOSYS 仍有两种，分别为 Python 与 nginx 合用启动记录中的 `io_setup`（ARM64、RV64 为 0，AMD64 为 206）及 Node.js 的 `io_uring_setup`（425）。

首次执行时，RV64 的 Node.js 用例在从 Alpine 公网更新 APKINDEX 时报告 TLS 错误。第二次重新运行所有 12 组并回放，摘要逐字节一致。复核现有记录可使用 `OUT=target/reports/web36b`、`IMAGE=target/selfhost-dev/g36` 和摘要中的完整提交。

[G18 脱敏摘要](integration-results.json)对应提交 `f2ab93d3de226c2c9d15f392404220a722a43a91`，镜像 SHA-256 为 `c93b8b57f03b705766d9ffe7a1df35051f6b28ff06a6bf518ad183fa17d29936`。三个架构的 Python 3.14.11-r0、nginx 1.30.9-r0、Node.js 26.15.1-r0（显式禁用 JIT）和 OpenSSH 10.6_p2-r0 均通过。各架构有两组安装及重启、一轮 SSH、一轮 ABI，共 18 次来宾启动和 18 次只读卷检查。历史批次的结果单独保存，不重复累计。

G18 的 nginx 仍报告 PR_SET_DUMPABLE 返回 EINVAL 和 io_setup 返回 ENOSYS。Node.js 运行中观察到 capget、sched_getparam、io_uring_setup 返回 ENOSYS，具体编号与轮次见摘要。同卷的 Python 与 nginx 共用启动记录，ENOSYS 列表随启动记录汇总，不按软件重复记数。

在 Linux 宿主从根目录运行，设置 IMAGE 为含 glenda.img 与 boot.index 的目录，REVISION 为该镜像的完整源提交号。命令需要全套动态探针、虚拟计数器和 SIGIO 支持。OUT 必须是新目录。脚本串行启动来宾，在可用内存低于 8 GiB 时等待。Python 与 nginx 共用一份卷，Node.js、OpenSSH 和 ABI 测试各用独立卷。原始记录仅留在本地私有目录，退出后销毁临时卷。

```sh
OUT=target/reports/web-integration-1
python3 -B tests/apps/integration.py "$OUT" --image "$IMAGE" --revision "$REVISION"
python3 -B tests/apps/integration.py "$OUT" --image "$IMAGE" --revision "$REVISION" --replay | cmp "$OUT/summary.json" -
```

回放不启动 QEMU。按架构核对镜像 SHA-256、安装与重启卷衔接、串口中每条应用命令的独立退出记录、系统调用、SSH 权限分离事件和动态探针。提交号由调用方提供，工具只验证格式。重复的启动记录会被拒绝。Python 重启只复查 SQLite，不再发起 HTTP 请求。每个架构分别计 4 个 Python、8 个 nginx、8 个 Node.js 请求及 4 次 SSH 连接。各项均成功时总计 60 个 HTTP 响应和 12 次 SSH 连接。

#### 四架构集成与原批次回放

旧批次仍默认要求 aarch64、riscv64、x86_64。若镜像包含第四个 LoongArch64 切片且已准备对应 Alpine 根卷和动态探针，可在运行与回放时都加 `--loongarch64`。下例还启用 nginx 静态文件与文件 AIO，要求四架构的 Web、Node.js、OpenSSH、ABI 记录全部齐备。每架构独立启动六次，四架构共 24 次。选择镜像站后，回放使用相同的 `GLENDA_ALPINE_MIRROR`。历史官方源报告沿用原设置。

```sh
export GLENDA_ALPINE_MIRROR=tuna
OUT=target/reports/web-integration-four
python3 -B tests/apps/integration.py "$OUT" --image "$IMAGE" --revision "$REVISION" \
    --loongarch64 --nginx-static --nginx-aio
python3 -B tests/apps/integration.py "$OUT" --image "$IMAGE" --revision "$REVISION" \
    --loongarch64 --nginx-static --nginx-aio --replay | cmp "$OUT/summary.json" -
```

单独运行 `web.py loongarch64` 时沿用上述 Web 选项，使用 `web_summary.py` 回放。单架构结果只代表对应的来宾。

### 调度与凭据查询

包含查询扩展的后续构建可运行 `python3 -B tests/apps/events.py query1 --image "$IMAGE" --work /tmp/glenda-apps --arch aarch64 --queries`。该项独立于上面的集成复核。sched_getparam 读取普通调度优先级 0。capget 支持三个版本和空数据参数的版本协商，按现有 root 身份和能力界限报告有效集与许可集，继承集为空。查询其他任务沿用 UnixProcess 的可见性规则，不可见或已经回收的 PID 返回 ESRCH。测试包含版本覆盖长度、错误指针、负 PID、fork 继承及降权。没有实现 capset、实时调度或内核转储策略。

下列独立单架构测试镜像均已通过 /queries 和只读卷检查，未计入 G18 的结果。

| 架构 | 单架构镜像 SHA-256 | 探针 SHA-256 |
| --- | --- | --- |
| aarch64 | `5baccc819b55717bbcc32baede9ad4657329cc51eedf9096e1fbb1535947e96f` | `410bafd6e4b79db5820c2a498d2dddf90d20c5724f66af61e633fab4c2060fc5` |
| riscv64 | `17c22a3ea7d96c590d996efc354648377827319b78194f1ee4aea3e4080e778f` | `8bc58c67d9e710f666fc27e59abf25345a3371f6084e9adac6d33456dde767ce` |
| x86_64 | `b5cba3ff4ff55660d41d4b83173376ff63e8f406dea74431b67f555be6bab0f0` | `89eb0b8520baa756bd5160b91b6cf3a45386d1207ac5b0ff87881559833c8ade` |

### 页驻留与进程隔离

[三架构实测](mincore-results.json)为每种架构各启动三个独立写层。动态 musl [探针](mincore.c)使用与 Linux 相同的系统调用，检查 4099 页稀疏映射、向量跨页、长度取整、保护变化、文件映射、fork 写时复制、映射空洞及错误码。其余两次分别复测 smaps 脏页隔离和共享内存与 futex。九次均正常关机并通过 `e2fsck -fn`。同一份 C 源码也在 x86-64 Linux 上通过。

Glenda 的 `mincore` 仅查询当前进程的映射。内核每批返回至多 4096 个字节，每页占一个字节。已分配的帧在变为 `PROT_NONE` 后仍驻留，可读的共享零页也计作驻留。没有物理帧的保护区返回 0，遇到未映射的空洞返回 `ENOMEM`。查询本身不会填充被查页面或开启脏页追踪。匿名映射的分配时机取决于实现。

```sh
set -eu
image=target/image/glenda-alpine/release/universal
out=$(mktemp -d)
for arch in aarch64 riscv64 x86_64; do
    python3 -B tests/apps/smaps.py "$arch" --image "$image" --output "$out/$arch-mincore" --mincore
    python3 -B tests/apps/smaps.py "$arch" --image "$image" --output "$out/$arch-smaps"
    python3 -B tests/apps/smaps.py "$arch" --image "$image" --output "$out/$arch-shm" --shm
done
```
