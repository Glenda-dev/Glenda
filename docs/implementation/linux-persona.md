# Linux Persona 跨机线程

对应 [CLUSTER_CONTROL_V1 §7.2](../design/CLUSTER_CONTROL_V1.md)。本页仅记录 Linux 专项。普通 Linux 启动、Native ABI 应用迁移和 VM1 客体的准入规则各自独立。

## 复现

从仓库根运行。需已构建当前 glenda CLI，离线 LLGo 工具链、四架构 UEFI、Clang/LLD、e2fsprogs、可用的非特权网络命名空间，以及 target/alpine 下经认证的 3.25.1 minirootfs。按照 [RNIC 说明](../../tests/cluster/rnic/README.md) 从 Linux 6.18 构建隔离仿真器，将含 initrd 和 linux/arch/x86/boot/bzImage 的目录设为 RXE。未准备 Nginx 时先在联网环境下载固定的 Alpine APK。测试在隔离环境中逐包重验 [SHA-256 清单](../../tests/cluster/persona/packages.json)，不会在来宾中取包。

```sh
set -eu
work=$(mktemp -d)
root="$work/nodes"
cache="$work/alpine"
for a in aarch64 riscv64 loongarch64 x86_64; do
  python3 tools/gonative/build.py "$a" ./tests/cluster/guest "$root/$a/init"
  python3 -B tests/cluster/persona/nginx.py --arch "$a" --cache "$cache" --prepare-only
done

run_linux() {
  a=$1
  name=$2
  workload=$3
  shift 3
  report="$work/$a-$name"
  python3 -B tests/cluster/run.py "$a" --glenda "$(command -v glenda)" \
    --root "$root" --report "$report" --cold-only --dev-slice --timeout 220 \
    --rxe "$RXE" --workload "$workload" "$@"
  python3 -B tests/cluster/persona/evidence.py "$report" --cache "$cache"
}

for a in aarch64 riscv64 loongarch64 x86_64; do
  run_linux "$a" threads persona
  run_linux "$a" threads-rc persona --profile 1 --allow-isolated-rc
  run_linux "$a" read linux-nginx --web-root "$cache"
  run_linux "$a" send linux-nginx --web-root "$cache" --linux-sendfile
  run_linux "$a" read-rc linux-nginx --web-root "$cache" --profile 1 --allow-isolated-rc
  run_linux "$a" send-rc linux-nginx --web-root "$cache" --linux-sendfile --profile 1 --allow-isolated-rc
done
```

该命令列出完整对照矩阵。下文单列实际跑过的组合。每轮使用新目录、三台 Glenda QEMU 和三台独立 Linux RXE 设备仿真器。避免同时构建同一 ISA 的两个产品实例。profile 0 使用 TLS 可靠传输。profile 1 仅在显式准许的隔离实验中经真实 RXE RC 数据通路，控制与认证仍在 Glenda 内。两种模式的应用内存均使用单独的 A/B 共享后备。核对每轮 membership.json 的 boots、persona、rxe.fresh.phases 及 fresh-{1,2,3}.log。RC 下可比较 active 和 final 的 A 到 B、B 到 A 业务通道计数。READ/WRITE 向量另计，不计作 Linux 文件读写。仅有 RNIC 初始化或 ivshmem 不足以证明实际传输。

## 实际执行边界

- A、B 的签名 cluster-v1 根纳入独立复核的 Linux 产品索引、24 个模块包、GFQ1 和 memory 授权。C 不取得应用窗口。A 的稀疏 ext4 启动盘还原在私有内存中，B 不挂第二份盘。内嵌 Linux 没有物理磁盘或网卡 MMIO。受信控制器用私有 LinuxStep 接口切换 Linux 服务根、独立栈和定时器。一次只在途一份线程现场，A 负责 Linux 系统调用及进程表，B 从真实用户态执行至系统调用陷入后交还。序列号、应用代次、TID、寄存器和权限不符时拒绝。现场和映射清单经 Portal 交割，不用应用共享页传控制命令。
- persona 使用标准 Linux 系统调用。主线程和远端 clone 线程对同一个 MAP_SHARED 对象做 2048 次严格交替的原子自旋。循环内没有系统调用，任何一方无法独自完成。检查堆分配 8192 字节、累计值 2098176、两份 TLS、私有 futex 和另一进程在匿名共享页的 futex。两端先后使用同一文件描述读出 G、F 并复核共享偏移 2，远端线程也在同一 TCP 连接收发。此项提供同进程并发证据。独立 [双节点夹具](../../tests/cluster/persona/README.md) 的受信测试通信页不参与此项验收。
- linux-nginx 从 Alpine 1.30.9-r0 原包提取程序，保留 musl 和动态依赖。测试客户作为 PID 1 启动 master、单 worker 和一个 aio threads 线程。B 仅执行该线程。A 从真实页表解析 COW 和共享别名，写页经授权窗口共享，B 的可执行页只能由受验副本在私有 RAM 映射。每次地址空间变化都重新停放、导入清单并核对摘要。A 调度本地线程时，遇到新的系统调用会等 B 交还现场后再结算。
- A 的 epoll 监听原 eventfd。eventfd 尚未排空时，再次成功写入也可产生输入边。检查 B 连续陷入序号及 A 的调用结果，关联打开的文件、accept 的连接和通知描述符。关闭 sendfile 时检查 pread，开启时检查 sendfile。客户逐字节比对 524301 字节回环 HTTP 正文，再以 SIGQUIT 等待正常退出。验证双方最后一次执行序号与映射退役，证据脚本对 persona 和 linux-nginx 分别拒绝 10 种和 11 种损坏日志。

## 验收记录

[精简结果](linux-persona-results.json) 保存每轮的原始汇总及三台控制台摘要、线程号、远端陷入数和双向业务计数。实测数值按轮次记录，取决于调度和 TCP 分段。可以用下列命令从私有报告目录重新生成。传入的目录必须是实际完成并保有三份串口和 membership.json 的轮次。

```sh
python3 -B tests/cluster/persona/result.py --cache "$cache" \
  "$work"/aarch64-{threads,threads-rc,read,send,read-rc,send-rc} \
  >"$work/summary.json"
go test ./services/unix/unix-files/guest ./services/executive/execution/guest
```

result.py 会复核成员 profile、三个节点完成标记及调度证据，并分别检查 profile 0 未使用 RC、profile 1 双向业务队列相对验收取样点有新增 SEND 和 RECV。记录中的 overlapping_dispatches 是 A 实际执行同一 worker 中另一线程时尚未收到 B 回复的不同序号数，不能推导两核同时执行了多少纳秒。并发交替的独立验证来自 persona 无系统调用自旋。

### 已复核的组合

以下按 A、B、C 三节点冷启动计，每行至少有一轮完整串口及成员报告通过复核。不同组合来自分阶段构建。较早的线程探针曾在私有构建副本中跳过当时尚未完成的另一条故障注入入口，集群和 Linux 线程路径仍按实际协议执行。Nginx 结果使用已合入 Native Web 入口的副本。开发过程中单机启动、双机测试页和三机测试失败均未列入此表。

| 负载 | 可靠传输 profile 0 | 隔离 RC profile 1 |
| --- | --- | --- |
| 多线程跟踪 | 四架构 | 四架构 |
| Nginx 关闭 sendfile | 四架构 | 四架构 |
| Nginx 开启 sendfile | 四架构 | 四架构 |

[24 轮证据](linux-persona-results.json)保留首批 18 轮并补齐 x86_64、riscv64、loongarch64 上 profile 0 开启 sendfile 和 profile 1 关闭 sendfile 的六轮。

四架构分别为 AArch64、x86_64、riscv64 和 loongarch64。Nginx 由 B 执行 TID 4，A 在远端请求在途时执行同一进程的 TID 3。关闭 sendfile 的各轮观察到 17 次 pread 和 17 次 eventfd 写，开启的各轮观察到 9 次 sendfile 和 9 次 eventfd 写。另在宿主跑过 Unix Files 和 Execution 两包测试，包含 eventfd 连续未排空写入时多观察者、一次性监听与输出边缘隔离。

### B 失联与三机重启

[recovery.py](../../tests/cluster/persona/recovery.py) 用另一组独立三机运行验证失联处理。必须使用全新目录。下例使用可靠传输，只有显式加 `--allow-isolated-rc` 才在隔离网络中使用 profile 1。运行前需重建包含 HoldPersona 试验开关的控制器。

```sh
a=x86_64
for case in threads send; do
  set --
  if [ "$case" = send ]; then set -- --web-root "$cache" --linux-sendfile; fi
  python3 -B tests/cluster/persona/recovery.py "$a" --glenda "$(command -v glenda)" \
    --root "$root" --report "$work/$a-reboot-$case" --dev-slice --rxe "$RXE" "$@"
done
python3 -B tests/cluster/persona/result.py --cache "$cache" \
  "$work/$a-reboot-threads" "$work/$a-reboot-send"
```

1. B 的签名测试配置仅在 Linux 试次首轮持回第一次真实用户陷入的答复。地址空间清单仍正常传递。测试器从串口核对持回标记后停止 B 来宾和 B 的 RNIC 进程。A 必须用同一个请求号、两个启动身份和陷入序号报告结果未知，停止控制程序并拒绝继续执行。A、B 都不能报告正常退役或应用完成。
2. 停止其他来宾，保留三块控制盘以及测试身份。控制盘头部 32 MiB 在重新启动前逐盘核对 SHA-256。恢复时不允许再次格式化，三机启动代次必须全部增加，持久记录必须前进。新应用有独立共享窗口及 Linux 执行代次。C 在两个阶段均没有应用窗口。重放检查器对失败轮另做七种证据破坏检查。
3. 恢复轮运行一次完整的新应用。在 Nginx 试次中，未修改的 Alpine 程序保留 master、一个 worker 和一个文件线程。客户先在第一条连接读取 524301 字节，保持连接，同时另开第二条连接读取 4097 字节区间，再回到第一条连接读取 65549 字节区间。客户核对 HTTP 200、206 和所有正文。sendfile 对照还核对两次 accept 的不同 FD 及三段对应的远端实际文件发送进度。

[x86_64 三组失联与重启记录](linux-persona-recovery.json)覆盖 profile 0 的普通线程探针和 Nginx sendfile，以及 profile 1 的 Nginx pread。
这项测试验证故障后终止旧执行和重新建立干净的新执行。它不验证故障期间 HTTP 连续服务，不把 B 丢失当作计划撤空 A。按 [Native 迁移 §12](../design/NATIVE_MIGRATION_V1.md) 的范围，Linux 前端测试单列。应用执行代次和 Linux 陷入回送也不能代替原生用户线程停放、激活及退役的凭据。

### C 卷、旧 TCP 和 Linux 打开文件的分步交接

[单独试次](../../tests/cluster/persona/service.py) 使用前述四片控制器根和 RXE 设备。程序 [keeper.c](../../tests/cluster/persona/keeper.c) 是自编的 Linux PID 1。这一组将 Linux 权威服务放在 B，避开尚未定义的 Linux 进程表跨机装载。C 是外部 TCP 和真实 ext4 卷的提供者，A 是原卷写方。

```sh
for mode in tls rc; do
    set --
    if [ "$mode" = rc ]; then set -- --allow-isolated-rc; fi
    python3 -B tests/cluster/persona/service.py x86_64 --glenda "$(command -v glenda)" \
        --root "$root" --report "$work/keeper-$mode" --dev-slice --rxe "$RXE" "$@"
done
python3 -B tests/cluster/persona/keeper_evidence.py "$work/keeper-tls" "$work/keeper-rc"
```

1. Linux 在 B 的隔离环境监听回环 TCP。C 对外监听 8080。B 的[控制器](../../tests/cluster/guest/keeper.go)持有 C 的流对象，通过同一个内部 TCP 连接转发字节。控制器检查 C 的 ext4 UUID、inode、硬链接和长度。签名根指定仅一个预分配的 4096 字节缓存数据块，装入前必须整页命中哨兵。该块与共享内存文件不同。
2. C 的 40 代只读视图关闭并向原客户返回 `aaaaaaaa` 后，B 释放已处理的 Prepare 应答。A 写入 `Glenda-A`，完成持久决定、拒绝旧 flush。B 已获写权限，等待停止 A。A 的两轮 Review 汇集三个本机服务，测试端要求三个节点各自记录交接，再停 A 和其独立 RNIC 仿真器。
3. B、C 恢复多数派，查询原操作结果。B 使用继承的游标写 `Glenda-B`，同步并重开 C 端文件。B 更新 Linux 缓存页至 42 代，Linux 原文件描述符保留偏移 8，读取这八字节，写入 `Linux-B!` 后游标到达 24。控制器只允许修改 16…23 字节，回写 C 并读回确认后，经原 TCP 返回 `Glenda-B`。另一条外部连接触发第二次 Linux accept，原 Linux 文件描述符重新定位并返回 `Linux-B!`。关机后对 C 分区执行 `e2fsck -fn`，用 debugfs 导出文件，逐字节检查 4096 字节。
4. x86_64 的 profile 0 与隔离 profile 1 都已通过上述三个请求。此处 Linux 使用自己的 open、read、write、lseek、accept 和 close。卷同步边界由受信控制器显式发起，测试限定于这一个仍链接的定长文件。它不提供通用远程 VFS、链路透明接管、TCP 内核现场转移，或从 A 重建 Linux 的 PID、文件描述符、等待和定时器。

### Linux 子线程归还

在上面两条 keeper 命令额外加 `--worker`，使用新的报告目录。此选项只对独立的 service.py 生效。[两条 x86_64 记录](linux-persona-keeper.json)均在前述交接步骤之前多做一次跨机执行。B 的 PID 1 通过受信 grant 文件映射 2 MiB 共享区，在授权映射前先创建跨进程共享匿名页等待者，再 clone 出 TID 3。双方以相同的 RX 代码页运行，子线程的 TLS、栈和目标缓冲区处于共享区。B 持有 PID、地址空间和打开的文件。A 初始化共享区并运行子线程，B 保留 Linux 调度槽位。A 在 read 陷入后交回现场，清除映射、退役任务并回复。B 先在原槽位恢复同一运行代次的子线程，才允许下一次 Linux 调度。子线程确认 TLS，完成第一次读取并在私有 futex 上等待。PID 1 对跨进程共享等待和私有等待分别执行 CMP_REQUEUE，要求各移动一项且原地址唤醒为零，才允许发出第一次外部答复。

A 与网卡仿真进程退出后，原长连接的第二条命令触发 PID 1 对两个目标地址分别唤醒一次并重试。两组均返回 1、0。PID 1 核对共享页的变更和子进程退出状态。原子线程继续用初始 FD 从偏移 8 读取 42 代的 `Glenda-B` 并检查 TLS。PID 1 检查清除的 child_tid、子线程完成字和共享游标，再回写 `Linux-B!`。这两份等待在 B 上登记并结算，尚未验证从 A 搬移 Linux 等待队列或与超时竞争。

TLS 和隔离 RC 试次均要求 A 的映射撤销早于 COMMIT，且旧 TCP 回复和 Linux 缓存回写晚于 A 与其仿真网卡进程退出。报告记录本机套接字地址、存活端完成计数、全文件摘要、原始控制台与成员报告摘要。使用 `keeper_evidence.py` 对两个新报告目录重放即可核对。该一次性移交在 Linux 系统调用边界发生。原 Linux 权威仍驻留 B。现行卷协议转移的是原挂载和打开文件的有限记录，未定义完整 Linux PID 表、等待队列、epoll 观察者和任务组的跨机重建。

### 卷交接期间的 Alpine Nginx

在 x86_64 上向同一 keeper 部署加入 Alpine 的 Nginx 1.30.9、单 worker 与单线程 aio 池。四个试次各自启动全新的三个节点。脚本沿用上文的 `root`、`cache`、`work` 和 `RXE`。

```sh
for mode in tls rc; do
    for path in off on; do
        set --
        if [ "$mode" = rc ]; then set -- --allow-isolated-rc; fi
        if [ "$path" = on ]; then set -- "$@" --sendfile; fi
        python3 -B tests/cluster/persona/service.py x86_64 --glenda "$(command -v glenda)" \
            --root "$root" --report "$work/http-$mode-$path" --dev-slice --rxe "$RXE" \
            --worker --nginx "$cache" "$@"
    done
done
python3 -B tests/cluster/persona/keeper_evidence.py \
    "$work/http-tls-off" "$work/http-tls-on" "$work/http-rc-off" "$work/http-rc-on"
```

C 持有外部 TCP 和 ext4 卷。B 的 PID 1 把三条八字节命令分别转换成对 `/handoff` 的 HTTP Range 请求。Linux 上的 Nginx 从对应缓存页提供第 0…7、8…15、16…23 字节，依次返回 `aaaaaaaa`、`Glenda-B`、`Linux-B!`。PID 1 在每次回送前检查 206 和响应正文是否与原文件描述符的读取相符。新连接在原 Nginx 连接仍打开时建立，直到三次响应结束才通知 master 正常退出。

[仿真记录](linux-persona-keeper-http.json)使用上一轮四片控制器根及 RXE 缓存，加入本轮 Linux 探针和 Alpine 文件。回放逐项检查 worker 的 clone、epoll、open、两次 accept、aio 线程的文件操作和三次 eventfd 通知。关闭 sendfile 时还检查 worker 的 writev，开启时直接检查 sendfile 的输出 FD。另按停机前后的系统调用记录核对子线程相同的文件描述符和读缓冲区，以及共享和私有 futex 各一次重排、一次唤醒、一次重复唤醒。

此处外部协议是八字节命令，HTTP 连接由 B 上的 Linux 发起。跨机执行的是 PID 1 的子线程。Nginx 整组在 B 驻留。此对照组单独核对 PID 1 的子线程执行与 Nginx 服务连续性。下组才向 A 派送原 Nginx 线程。

### 同一次 Nginx 跨机执行与停机后服务

上述命令增加 `--remote-aio`，报告目录从 `http-$mode-$path` 改为 `aio-$mode-$path`。本节使用 x86_64 的 `--worker --nginx` 组合，使用签名部署里的 `Web=1`。B 在整个试次持有 Linux 调度、打开文件和回环 TCP，C 持有外部 TCP 与持久卷，A 是初始挂载写方和临时的 Linux 执行节点。PID 1 只保留跨进程共享等待和客户操作。被送往 A 的线程由 Alpine Nginx 的 worker 自行 clone。

1. A 获准初始化 126 MiB 共享窗口，在启动阶段取得保留项，随后才接受绑定。B 暂停 Linux 执行，在 4 个地址空间根中检查别名，提升共享的可写页并发送有序清单。A 使用校验过的私有代码页，数据页仍在同一窗口。B 可以在 A 持有该线程的运行权时调度原 worker，遇到本地系统调用先停住，直到 A 交回现场。回放把本地执行记录的 TID 与 clone 发起者交叉核对，把远端 TID 与 clone 返回值、执行代次和连续的陷入序号核对。记录说明同进程两条线程的调度重叠，不测量物理同时执行的时长。
2. A 在首个文件调用和事件通知处分别陷入。B 在原槽位分派系统调用，第一次 eventfd write 前先要求 A 退役执行权并清除副本。只有收到退出回执，B 才能在原现场继续运行该线程。开启 sendfile 时文件内容可能先到达套接字，B 仍扣留首个外部答复，直到原线程再次提交 FUTEX_WAIT_PRIVATE。回放还需找到进入阻塞的 1013 记录，且它必须早于开放交接。
3. 停 A 与网卡仿真器后，第二条命令仍在旧连接上发出。原 worker 唤醒原 aio 线程的同一 futex，原线程继续处理第二、三次文件请求。对照 PID 1 的跨进程共享等待、原 FD 和共享卷内容，核对原 master、单 worker、单 aio 线程、两个 accept、各三次 eventfd 和相应文件调用。第三条响应后才正常退出。关闭 sendfile 时回放核对 writev 的输出套接字，开启时直接核对 sendfile 的输出套接字。

```sh
set -- "$work/aio-tls-off" "$work/aio-tls-on" "$work/aio-rc-off" "$work/aio-rc-on"
python3 -B tests/cluster/persona/keeper_evidence.py "$@"
python3 -B tests/cluster/persona/aio_negative.py "$@"
```

[实测回放](linux-persona-keeper-aio.json)沿用隔离测试目录的 CLI、RXE 和未运行的其他三种 ISA 根，重编 x86_64 控制器和内核。复验只使用 [Alpine 固定包](../../tests/cluster/persona/packages.json) 和隔离的合成数据。负例在内存中分别改动一项来宾记录，再调用同一个回放器检查身份、代次、描述符、等待和连续性，不修改原日志。

四个试次的内核摘要相同，master、worker 和 aio 的标识分别为 3、4、5。每轮提升 999 页，A 校验 3076 页的映射清单。线程 5 在 A 陷入 6 次，归还后等待地址为 `0x807909d4`。线程 4 接受两个套接字，三次响应使用 FD 3、3、9。每组 16 种独立扰动都被拒绝。

| 数据通路 | 文件操作 | 远端尚未归还时 worker 的本地执行记录 | 停 A 后 B、C 双向 SEND 和 RECV 各自增量 |
| --- | --- | ---: | ---: |
| TLS | pread64 | 9 | 0 |
| TLS | sendfile | 10 | 0 |
| 隔离 RC | pread64 | 9 | 228 |
| 隔离 RC | sendfile | 8 | 228 |

本试次的两类等待均由 B 登记并结算。A 交还的是 aio 执行现场和原卷写权。它没有把 A 上的通用 Linux 协调者、等待队列、定时器或完整 VFS 搬到 B，也没有验证透明的外部 HTTP 接入、旧打开文件重命名及新建同名文件后的区别。

### 带私有等待的执行现场与同名文件替换

在上一节的四组命令中将选项改为 `--worker --nginx "$cache" --remote-aio --blocked`，分别使用新的 `blocked-$mode-$path` 目录。部署字段为 `Web=2`。控制会话仍使用双向 TLS，profile 1 的明文 RC 仅承载隔离网络内的合成数据。按以下顺序回放。

```sh
set -- "$work/blocked-tls-off" "$work/blocked-tls-on" "$work/blocked-rc-off" "$work/blocked-rc-on"
python3 -B tests/cluster/persona/keeper_evidence.py "$@"
python3 -B tests/cluster/persona/aio_negative.py "$@"
```

A 执行 Nginx 的原 aio 线程，越过第一次 eventfd 通知，停在下一次 `FUTEX_WAIT_PRIVATE` 陷入。B 的 Linux 环境先登记等待并把 PC 回退到 x86_64 的 syscall 指令。内核逐项检查槽位、TID、调用号、操作和回退距离，清空可运行现场，并以整个续执行包的 SHA-256 绑定现场、代次与陷入序号。封闭期间拒绝继续调度。A 从仍持有的陷入现场重建重试包，匹配请求后清空本地现场并交回。B 的控制器收到 A 的退役确认后才允许按原摘要恢复该槽位。A 退出后原 worker 唤醒该线程，第二次文件操作仍由同一 TID 执行。协调者和 futex 排队登记始终驻 B，回交的是已登记等待对应的执行现场，未覆盖 A 上等待队列迁移、超时与唤醒竞争。

文件在两处各有实际的打开操作，两边的 FD 编号和 inode 各自独立。

- C 提供持久块设备。B 获取写权后核对卷 UUID，以可写 VFS 打开原文件，再将 `handoff` 改名为 `renamed`，同名新建 `handoff`，写入 `Fresh-C!` 并同步。B 再次打开新名字，检查新旧 inode 不同，旧描述读出 `Glenda-AGlenda-B`，新描述读出替换内容。旧描述一直保留到 Linux 返回脏页，核对未变区域后从原游标 16 写入 `Linux-B!`，同步并检查游标 24。卸载后另按改名路径复读，停机后运行 e2fsck 并用 debugfs 导出两份文件逐字节比较。
- B 的 Linux PID 1 在停 A 前已打开缓存卷上的 `/handoff`。控制器按已授权块更新原页，经本机中继把 C 卷新文件实际读出的八字节交给 PID 1。它执行 renameat、排他新建、写入、关闭，再首次只读打开新名字。原 FD 在此期间保持打开，原游标从 8 继续，按偏移 16 写入并复读。回放检查这段窗口内的打开次数、路径指针、关闭次序和游标。Linux 缓存卷没有刷新权限，持久化仅由 C 卷同步和离线盘证据确认。没有证明 Linux 本地 FD 可直接引用 C 上的同一打开文件描述。
- 原 Nginx 连接先读 `/handoff` 的 0…7，再读 `/renamed` 的 8…15。新连接首次读取替换后的 `/handoff` 的 0…7。三次 206 正文分别与原 FD 或新文件的实际读数核对。外部 TCP 留在 C，八字节命令由 B 的 PID 1 转为回环 HTTP，外部客户没有直连 Nginx。

PID 1 在启动 Nginx 前建立私有匿名页和共享等待页。子进程睡在共享 futex，直到停 A 后被父进程唤醒。子进程写入私有页时，B 核对实际写缺页及底层页复制，记录缺页地址和 TID。父进程等待子进程成功退出后检查原数据。这一项只覆盖 B 上的写时复制，未覆盖远端按需取页。

[四组回放](linux-persona-keeper-blocked.json)使用隔离测试目录内的 CLI、RXE、基础内核源码与其余三种未执行的 ISA 根，更新本轮内核模块、部署脚本和 x86_64 控制器。四组使用同一内核摘要。master、worker、aio 的 ID 分别为 3、4、5。A 的第七次陷入为 futex，重试 PC 为 `0x400698cc`，等待地址为 `0x807909d4`。Linux 原 FD 为 4，首次只读打开新文件返回 7。C 上旧 inode 为 12，新 inode 为 14。TID 2 在 `0x3100000` 触发写时复制，子进程写入 23，父进程保留 17。每组分别拒绝 26 种串口证据扰动，覆盖提前关闭或替换旧 FD、错误的重试 PC、同名新文件仍指向旧 inode 和缺失的写缺页证据等。反例仅检验回放器。

| 数据通路 | 文件操作 | A 仍有在途调用时 worker 的本地执行记录 | 停 A 后 B、C 双向 SEND 和 RECV 各自增量 |
| --- | --- | ---: | ---: |
| TLS | pread64 | 10 | 0 |
| TLS | sendfile | 8 | 0 |
| 隔离 RC | pread64 | 10 | 354 |
| 隔离 RC | sendfile | 9 | 354 |

### 共享 futex 等待责任交接和停机后首次读取

在上一节的四组命令中再加 `--wait-owner`，使用独立的 `wait-$mode-$path` 报告目录。此组合要求 `--worker --nginx "$cache" --remote-aio --blocked`，签名部署使用 `Web=3`，本节记录 x86_64。增加的代码只在本地 Linux PID 1 执行，链接时该探针上限为 8 KiB，远程线程的单代码页上限仍为 4 KiB。

```sh
set -- "$work/wait-tls-off" "$work/wait-tls-on" "$work/wait-rc-off" "$work/wait-rc-on"
python3 -B tests/cluster/persona/keeper_evidence.py "$@"
python3 -B tests/cluster/persona/aio_negative.py "$@"
go test -race -count=3 ./services/management/control/migration
```

**实际等待责任。** 两个 Linux 子进程执行四次带相对期限的共享 FUTEX_WAIT。父进程用 FUTEX_WAKE 唤醒，并分别重试原操作和另发一次唤醒。B 的驻留层只针对签名组合的四个字拦截 x86_64 调用，检查地址、操作、匿名共享页租约、比较字和 timespec，并保留原任务槽。B 向 A 提交期间不放行其他 Linux 写者。A 的控制器经认证 Portal 接收请求，由本机 `WordQueues` 实际比较、登记、启动单调计时、裁决和答复。等待的业务 Op 低位使用试次内的唯一序号，登记代次沿用该号，重复提交使用新 Portal 包络、原业务号与完整输入。B 不再向本机 unix-wait 重复登记这四项。

- 交接前，A 判定第一项由唤醒胜出，第二项由 50 ms 超时胜出。重唤第一项和晚唤第二项均返回零。父进程继续启动 Alpine Nginx 时，A 另持有两项未决等待。
- 线程封闭时，B 请求 A 封闭两项未决等待。每项由 [SingleCut](../../services/management/control/migration/single_wait.go) 核对原键、版本、业务号和唯一排队位置。拒绝尚在比较、有额外等待者、唤醒历史或重排记录的键。A 在决定锁内阻断旧计时回调和旧队列，并确认强制旧代到期被拒绝。重发封闭请求必须取回同一份记录。
- B 核对双方启动代次、移交号、原等待登记和剩余时间。只有收到 A 退役成功的答复才按原业务号和等待代次导入，键版本从 1 升至 2，保留已成功的比较。B 沿用原提交前记录的本机单调截止点，将排队、封闭、重试和传输耗时一并计入。重复导入不重置计时器。连接丢失或超时不会触发接管。
- 停 A 后，B 对第三项先唤醒，对第四项先超时。每次成功唤醒都立即向同一登记提交迟到的到期请求，检查胜者不变。各等待只向原槽投递一次。父进程验证实际唤醒数并回收两个子进程。单测还并发提交 Wake 和 Expired，在两种顺序下核对结果一致及原号重试。

**冷读。** 原交接文件的 GEO1 记录固定为 4096 字节。另用 C 同卷上已存在的 20 KiB `/input` 验证未缓存页。B 在卷代次 40 只记录该文件的 inode、长度和卷 UUID。Linux PID 1 在撤空前打开缓存卷的 `/input`，初始数据均为标记字节。停 A 后，原 FD 首次调用 pread64，偏移为 16384。B 在陷入处确认已清除到 A 的执行关联且成员层不再提供 A 的普通关联。它以卷代次 42 新建到 C 的只读块会话，按原 UUID、inode 和长度核验仍链接的文件。从 C 取回最后 4096 字节后，驻留层只填入已授权缓存页。原 Linux 调用继续，PID 1 比较全部字节。回放另核对 C 数据页摘要和先后顺序，拒绝先读、提前关闭或以其他 FD 替代。

此项仅验证特定共享键和单项队列的运行中移交。Linux 进程协调者、共享页和私有 futex 仍由 B 管理。已结清的源端等待全部在退役前交付，本试验没有迁移跨重启去重日志、通用 unix-wait 服务或任意多等待者队列。冷读是一个签名缓存槽的同步填充，不涵盖通用 VFS、删名后的远端打开描述或分布式内存缺页。A 的拓扑配置和历史身份仍保留。仅清除业务执行关联并核对不存在可复用的普通连接。

[四组仿真回放](linux-persona-keeper-wait.json)使用隔离构建缓存中的 CLI、RXE、基础内核源码及未执行的三种 ISA 根，更新驻留层和部署脚本，并从工作树重编 x86_64 控制器。控制通路保持双向 TLS，明文 RC 只用于隔离网络合成数据。每组对照 36 个回放反例，分别拒绝了旧代激活、重置期限、重复交付、错误冷页摘要等证据。负例只检验回放，不计作来宾故障注入。

四组中 master、worker、aio 分别为 5、6、7，迁移时停止 6 个地址空间。C 卷冷读的 inode 为 13，原 Linux FD 为 5。第 3、4 项等待的初始预算分别为 120 s、20 s。下表记录 B 接手时剩余预算，测试不以其评判实机时延。

| 数据通路 | 文件操作 | 第 3 项剩余秒数 | 第 4 项剩余秒数 | 停 A 后 B、C 双向 SEND 和 RECV 各自增量 |
| --- | --- | ---: | ---: | ---: |
| TLS | pread64 | 115.529 | 15.658 | 0 |
| TLS | sendfile | 115.509 | 15.640 | 0 |
| 隔离 RC | pread64 | 110.839 | 11.378 | 387 |
| 隔离 RC | sendfile | 109.994 | 10.587 | 387 |

### 外部 HTTP、半关闭与旧结果查询

在上一节的命令上加 `--http-wire`，分别使用新的 `wire-$mode-$path` 目录。签名部署为 `Web=4`，保留共享等待移交、冷读、重命名和原 Nginx 线程的现场交接。仍使用 x86_64、单 worker 和单线程 aio 池。Nginx 可执行文件未改动，配置增加四个应答头，分别回显请求随机值、worker PID、连接号和该连接的请求计数。

```sh
set -- "$work/wire-tls-off" "$work/wire-tls-on" "$work/wire-rc-off" "$work/wire-rc-on"
python3 -B tests/cluster/persona/keeper_evidence.py "$@"
python3 -B tests/cluster/persona/aio_negative.py "$@"
go test -race ./services/network/network/stream
```

**两端的连接。** 宿主隔离网络里的客户直连 C 的 8080。C 拥有 TCP 状态、监听队列、已接受的外部套接字与未消费接收缓冲。只有 B 获准经 Portal 操作它们。B 本机控制器将外部请求送往回环连接上的 Linux PID 1。PID 1 在另一条回环连接上把请求原样交给 Nginx 的 18081，检查正文，将原始响应完整交回。控制器与 PID 1 之间有私有控制字、长度和独立的八字节文件读数。实际 HTTP 报文中没有这些附加字段。B 核对正文和读数后让 C 返回完整原始响应，外部客户按自己的请求随机值、Range、长度、响应正文及 Nginx 连接计数复核。客户和 B 分别计算三对请求与响应的 SHA-256，回放要求逐对匹配。

**停机边界。** 收到第一次完整响应后，客户在同一个 TCP 连接上预发第二个请求的 85 字节前缀，包含一半的新随机值。B 通过 C 的 Peek 和 WaitAll 确认前缀，记录摘要，保持 C 的接收游标。此后才允许开始撤空。A 和网卡代理退出后客户补发余下 20 字节并关闭自己的写方向。B 从 C 取回整个请求，核对原前缀，再读取 EOF。客户在原连接继续接收第二份完整响应，确认 EOF 后另建外部连接。回环侧也在原连接仍打开时建立新连接，三个响应完成后 master 与 worker 正常退出。

**结果与资源。** 首次 Accept 保存操作号。B 提交首次 Send 后仅保留查询句柄，客户已经收到响应时 B 尚未领取发送结果。停 A 后 B 沿原会话用相同业务号两次 CHECK，C 分别返回原连接号和首次发送字节数。B 也按原等待号两次核对旧唤醒与超时结果。这里主动推迟领取结果，无须模拟断开 B、C 关联。网络层单测还在关闭套接字后重查，在解除绑定后要求拒绝。另一笔受控发送完成后，重复 Finish 必须失败，重复 Release 不重获数据，重复调用与 CHECK 均只能返回原结果，客户检查至 EOF 以排除重发。接收数据的一次性输出令牌不在标量查询接口的范围内。

**共享文件偏移。** PID 1 在撤空前对原文件执行 dup。撤空及同名替换后，别名从偏移 8 读取，原 FD 观察到偏移 16。原 FD 继续写入，别名观察到偏移 24。关闭别名后原 FD 仍可定位和复读。原 FD 与冷读 FD 的检查分别保留，回放只在别名有效期间核对其读写，允许关闭后由套接字复用编号。

此项只支持三种受限的 HTTP/1.1 GET 和八字节范围响应，保留 B 原有 Linux 实例。外部 TCP 与回环 TCP 各自独立。没有把 C 的外部套接字直接安装成 Linux FD，未迁移 C 的 TCP 状态，也没有迁移完整 Linux 协调者、私有等待队列、epoll 观察者或任意路径的 VFS 权威。

[四组仿真回放](linux-persona-keeper-wire.json)使用上一节的隔离构建缓存与内核，重编 x86_64 控制器及本地 PID 1，分别验证 TLS 和隔离 RC 的 pread64 与 sendfile。控制通路始终为双向 TLS，明文 RC 只承载隔离合成数据。四组 Nginx worker 均为 6，连接号依次为 1、1、2，完整响应分别为 354、355、348 字节。Linux 原 FD 为 4，别名为 6。停机后 B、C 的发送和接收完成数各自增长，TLS 两组均为 0，隔离 RC 两组均为 388。每组回放分别拒绝了 44 项证据扰动，包括原号不匹配、未观察半关闭、篡改响应摘要和重用随机值。反例只验证回放器。

### Linux FD 直连 C 的监听器和远端套接字

在上一节的 `--http-wire` 组合上加 `--direct-sockets`，分别使用新的 `direct-$mode-$path` 目录。部署值为 `Web=5`。B 的签名清单标识为 `GDB1`，内嵌控制器可调网络服务的私有方法 64 到 71。驻留服务之间的调用由 64 位方法掩码约束，网关拒绝方法号大于等于 64 的请求。Linux 程序沿原 Persona、Unix socket 和网络服务入口访问 FD，不能发布连接或灌入数据。

```sh
set -- "$work/direct-tls-off" "$work/direct-tls-on" "$work/direct-rc-off" "$work/direct-rc-on"
python3 -B tests/cluster/persona/keeper_evidence.py "$@"
python3 -B tests/cluster/persona/aio_negative.py "$@"
go test -race -count=3 -tags glendaguest ./services/network/network/guest
```

**监听和接收。** C 预建 TCP 监听器并保留外部积压队列。Alpine 原版 Nginx 在 B 绑定 `0.0.0.0:8080`。网络服务用本机 IP 栈保留句柄和端口，代理该监听器的 listen、poll 和 accept。B 等到 Nginx 监听后才通过 Portal 对 C 发起 Accept。B 用 C 的 Peer 结果和真实连接号发布一个就绪项。原 worker 的 epoll 和 accept4 领取这一项。回放将两次对端地址与宿主客户的实际本地地址逐一比较。

**数据和关闭。** Nginx 的读、writev 和 aio sendfile 使用网络服务的有界收发缓冲。B 控制器提交 C 已读取的原始请求字节和 EOF，收集 Nginx 的输出，经 Portal 送回原连接。PID 1 的独立本地控制连接只交换阶段指令、文件读数和确认字。回放拒绝 PID 1 发起 connect。原连接上的第二次请求前缀留在 C，撤空后连同剩余字节和半关闭一并交给 B。控制器在各阶段核对发出数据，并转交 TCP_NODELAY 设置。旧流必须等到 worker 处理完 EOF 并执行 close 后才能回收代理句柄。在原号查询后，控制器才关闭 C 上的旧套接字。随后的 accept4 可以复用 Linux FD 数字。回放要求旧 FD 关闭在先，两次 C 连接、客户元组、网络服务句柄与 Nginx 连接号各自不同。

**范围。** 这是一个预授权 IPv4 监听器和单个活动流的串行试验，每方向缓冲 1024 字节。C 是 TCP 所有者。B 的控制器仍按三次已知请求的边界取数和检查响应，按试验阶段同步选项与关闭。Linux write 成功表示代理已接收字节，远端错误使试验失败。此项未验证任意字节流的异步背压、多连接并发、通用套接字选项、任意监听授权或 B 故障恢复。B 上 Linux 协调者与 epoll 观察者仍在原位。

[四组 x86_64 仿真回放](linux-persona-keeper-direct.json)使用隔离构建缓存，重编网络服务、内核、控制器与本地 PID 1。控制通路均为双向 TLS。TLS 数据通路的 pread64、sendfile 两组停 A 后 RC 完成计数增量均为 0。隔离合成数据明文 RC 的两组中，B、C 各自的发送与接收完成计数分别增加 391 和 390。原连接的 TCP_NODELAY 在前者停 A 后转交，后者在停 A 前转交。

四组均为 master 5、worker 6、aio 线程 7。worker 在监听 FD 4 上两次 accept4 都得到 FD 3。C 的连接号依次为 1、2，B 的监听与两个流的网络服务句柄分别为 12、13、16。三份 HTTP 响应依次为 354、355、348 字节。每组回放都拒绝 50 项证据扰动，包括错配客户地址、遗漏旧流关闭、复用流句柄、删除 NODELAY 和添加 PID 1 回环连接。反例仅覆盖回放判据。

### 同一套接字试验的四种 Linux ABI

每次用相同 ISA 的三台来宾。控制器从原始寄存器帧取系统调用号，重试距离与 Persona 的阻塞路径保持一致。回放先检查每台机器启动时报告的 ELF 机器号，再按部署选择原始 syscall 号和参数。RV64 可以在半字边界执行 ECALL，重试仍回退四字节。表中寄存器槽从零开始，调用号依次为 pread64、sendfile、write、futex、accept4。

| ISA | ELF 机器号 | 调用号寄存器槽 | 回退字节 | 原始调用号 |
| --- | ---: | ---: | ---: | --- |
| x86_64 | 62 | 0 | 2 | 17、40、1、202、288 |
| riscv64 | 243 | 17 | 4 | 67、71、64、98、242 |
| aarch64 | 183 | 8 | 4 | 67、71、64、98、242 |
| loongarch64 | 258 | 11 | 4 | 67、71、64、98、242 |

子进程写出就绪字后才执行 WAIT，父进程可能在首次登记前尝试唤醒空队列。仅在此窗口允许源端的第一个键返回零次唤醒。A 记录每个空队列操作的唯一序号，B 以原号重复提交并核对返回。回放检查这些操作均在首次登记之前、从 1 连续编号、未混入其他键或已迁往 B 的队列。已登记的四次等待仍须各自只交付一次。

沿用前文四种架构的控制器根目录、包缓存和隔离网卡代理。每个试次使用新目录。以下命令只在隔离仿真中传递合成数据，控制通路始终为双向 TLS。

```sh
for a in riscv64 aarch64 loongarch64 x86_64; do
    for mode in tls rc; do
        for op in read send; do
            set --
            if [ "$mode" = rc ]; then set -- --allow-isolated-rc; fi
            if [ "$op" = send ]; then set -- "$@" --sendfile; fi
            dir="$work/direct-$a-$mode-$op"
            python3 -B tests/cluster/persona/service.py "$a" --glenda "$(command -v glenda)" \
                --root "$root" --report "$dir" --dev-slice --rxe "$RXE" --timeout 260 \
                --worker --nginx "$cache" --remote-aio --blocked --wait-owner \
                --http-wire --direct-sockets "$@"
            python3 -B tests/cluster/persona/keeper_evidence.py "$dir"
            python3 -B tests/cluster/persona/aio_negative.py "$dir"
        done
    done
done
```

[新增三架构的十二次回放](linux-persona-keeper-abi.json)按每种架构的 TLS 读取、TLS sendfile、隔离 RC 读取、隔离 RC sendfile 排列。每次原 master、worker、线程的 ID 为 5、6、7，客户三次响应使用的连接编号为 1、1、2，响应字节数为 354、355、348。每次首次登记前观察到一次空唤醒，回放分别拒绝 54 项改写。下表的次数按上述四种组合排列。

| ISA | 等待重试 PC | 远端陷阱次数 | 等待期间本地调用次数 |
| --- | --- | --- | --- |
| riscv64 | `0x40052b9e` | 7、7、5、6 | 11、7、14、15 |
| aarch64 | `0x40060cf8` | 7、7、6、7 | 7、8、15、10 |
| loongarch64 | `0x40078458` | 7、7、5、6 | 7、9、14、16 |

三架构的控制器在 `745d453` 的独立快照上同步本次 keeper 和 Persona 改动，采用单 ISA 开发镜像与原 EFI 路径。AMD64 沿用[此前四次回放](linux-persona-keeper-direct.json)，本轮重新校验原始记录，每次拒绝 52 项改写。以上结果仅覆盖同 ISA 的三机仿真，未检验随后变更的 PCI 发现和多核调度，也不提供物理网络隔离证明。

## 范围和差距

- A 上 Alpine Nginx 的跨机线程组合仅验证单一指定线程和 A 持有的 Linux 权威状态。关闭 sendfile 与开启的命令分别保留，不能以 pread 替代 sendfile 的实证。运行的是 Alpine 原始 Nginx 程序，启动环境为最小依赖卷，客户是自编 Linux 小程序。使用 A 的回环 TCP 和内存根盘，未接入 C 上外部 TCP 入口或持久卷。未证明撤空 A、停止 A 后继续服务、任意进程和多线程组迁移。
- 动态窗口限 126 MiB。每次地址空间改变都检查完整有序清单，尚未做增量压缩或热路径性能承诺。失败时关闭本执行实例，不提供中途续传、主从切换或跨重启重放。
- 三台附加 Linux QEMU 只仿真设备。仿真结果不能说明真机一致性或 RNIC 性能。多套并发运行造成宿主严重换页时，出现过成员超时和在途结果未知。这些轮次未计通过。复跑时应限制并行套数，保存所有失败的串口及网络计数。
