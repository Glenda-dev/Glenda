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
| Nginx 关闭 sendfile | 四架构 | AArch64 |
| Nginx 开启 sendfile | AArch64 | 四架构 |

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

这项测试验证故障后终止旧执行和重新建立干净的新执行。它不验证故障期间 HTTP 连续服务，不把 B 丢失当作计划撤空 A。按 [Native 迁移 §12](../design/NATIVE_MIGRATION_V1.md) 的范围，Linux 前端测试单列。应用执行代次和 Linux 陷入回送也不能代替原生用户线程停放、激活及退役的凭据。

## 范围和差距

- 仅验证单一指定线程和 A 持有的 Linux 权威状态。关闭 sendfile 与开启的命令分别保留，不能以 pread 替代 sendfile 的实证。运行的是 Alpine 原始 Nginx 程序，启动环境为最小依赖卷，客户是自编 Linux 小程序。使用 A 的回环 TCP 和内存根盘，未接入 C 上外部 TCP 入口或持久卷。未证明撤空 A、停止 A 后继续服务、任意进程和多线程组迁移。
- 动态窗口限 126 MiB。每次地址空间改变都检查完整有序清单，尚未做增量压缩或热路径性能承诺。失败时关闭本执行实例，不提供中途续传、主从切换或跨重启重放。
- 三台附加 Linux QEMU 只仿真设备。仿真结果不能说明真机一致性或 RNIC 性能。多套并发运行造成宿主严重换页时，出现过成员超时和在途结果未知。这些轮次未计通过。复跑时应限制并行套数，保存所有失败的串口及网络计数。
