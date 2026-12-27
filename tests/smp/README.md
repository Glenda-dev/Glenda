# Linux Persona 多核试验

当前实现和复现步骤见[对称执行与跨核验收](symmetric.md)。下文保留早期批处理方案的基线、试验方法和限制。

## AMD64 负载

本试验在同一来宾运行真实的静态 musl 程序。八个 pthread 共享页表与锁，每个线程分别维护 FS 下的线程局部变量、由 arch_prctl 设置的 GS 基址、独立的 TID 和浮点累加器。全部线程通过原子计数汇合前不再调用系统服务，单核也须依靠计时抢占推进。每个线程在 48 轮中每轮执行 120000 次标量浮点加法，争用一次用户态锁，每 16 轮主动让出并复查 TID。正常结束必须有 384 次受锁保护的更新，浮点结果合计 207360028。父线程完成全部 join 后才打印结果。

## AMD64 复现

从仓库根启动。使用已有的 x86_64 Alpine 基础卷、probe-sysroot 的 musl 头文件和静态库、GCC、debugfs、QEMU 和 OVMF。默认输入位于 `target/alpine/x86_64/`，可用 `--root` 和 `--sysroot` 覆盖。每次启动复制全新 ext4 层和固件变量，原始镜像只读。每轮按 1、2、4、8 核串行执行，默认三轮。报告目录必须尚未创建。

```sh
work=$(mktemp -d)
glenda --offline --config x86_64-alpine image --release --dev-slice --image-dir "$work/image"
python3 -B tests/smp/run.py --image "$work/image/glenda.img" --report "$work/live" --rounds 3
python3 -B tests/smp/run.py --replay "$work/live" | cmp - "$work/live/summary.json"
python3 -B tests/smp/negative.py "$work/live"
rustc --edition 2024 --test tests/smp/permit.rs -o "$work/permit"
"$work/permit"
go test -tags glendaguest ./services/persona/linux/guest
(cd tests/boot && python3 -B -m unittest test_amd64_smp)
```

若要单独检查每核特权切换、YMM、GS 与重映射，可另跑 [ring3 探针](../context/ring3/run.py)。

```sh
python3 -B tests/context/ring3/run.py --report "$work/ring3"
python3 -B tests/context/ring3/run.py --replay "$work/ring3"
```

## AMD64 结果与口径

[初版](baseline.json)为每个辅助核发放独立 10 ms 期限。[当前版](aligned.json)沿用主核当前切片的绝对截止时刻，剩余不足两次空闲唤醒间隔时跳过发放，按主核选中线程之后的顺序轮转候选。两组各 12 次 QEMU 11.2.0 TCG 实跑使用同一源文件、静态 ELF 和基础卷。开发快照以 `a923ea4` 为底，加入每核用户态切换、调度及 Linux Persona 变更。初版仅保留结果。实测镜像未纳入同期的 EFI PCI、ACPI 和设备驱动重构。

表中时间为三轮中位数，单位毫秒。倍数使用各版自身的单核中位耗时除以对应核数的中位耗时。每轮的 `elapsed_ns` 从来宾 CLOCK_MONOTONIC 的第一次 pthread_create 之前量到最后一次 pthread_join 和结果核对之后，包含线程创建、用户态等待、抢占和系统服务，不含开机、根卷挂载和最终输出。固定任务总量，未绑宿主核，共享宿主的其他负载会影响数值。三轮样本不能确定尾延迟或物理机扩展效率。

| vCPU | 初版耗时 | 当前耗时 | 当前倍数 | 初版回收耗时 | 当前回收耗时 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1433.29 | 1443.77 | 1.000 | 0 | 0 |
| 2 | 1542.66 | 1094.78 | 1.319 | 511.44 | 135.96 |
| 4 | 1289.14 | 961.96 | 1.501 | 383.29 | 160.57 |
| 8 | 888.83 | 831.65 | 1.736 | 177.28 | 135.32 |

`join_ns` 统计主核离开用户态后等待和取回本批辅助核结果的累计时间，与 pthread_join 耗时分开。`peer_ns` 累加所有辅助核的用户执行区间，包含切换开销。`overlap_ns` 累加各批参与核从最晚进入到最早退出之间的非负交集。起止点在 tasks::run 调用前后，反映虚拟 CPU 执行区间，不能证明物理指令逐周期并行。日志仅在重叠宽度创新高时记录对应一组原始起止 tick。回放检查同批不同 TID、不同槽位、AP 启动身份、根地址对齐和共同时间区间，要求峰值等于实际启动核数，多核需有 AP 计时抢占。单核拒绝任何 AP 工作计数。JSON 内保留逐轮原始关键行和完整日志 SHA-256。重放仍需原始目录，摘要本身不能替代原始日志。负例脚本分别改写或删除 12 项证据。

## 限定条件

- 仅在常驻 Linux Persona 的普通同线程组调度路径使用，最多七个辅助核。远程执行模式、待交付陷阱、非默认优先级、等待、待处理信号、rseq 登记和未完成首次恢复的候选不派发。新增路径没有扩展 Linux CPU 拓扑、亲和性或 rseq ABI。
- 主核串行处理系统调用、信号与页表修改。辅助核持有一份独占的执行帧，切回内核 CR3 并交回后才允许修改共享页表。写时复制留到该批全部退出后。待处置的系统调用和异常随线程保存，下次被选中时先交付再恢复用户执行。
- 每核有单项收件区、单调决定号和本地中断，AMD64 空闲时每毫秒复查，AArch64 在发布后以 SEV 唤醒 WFE 等待者。当前共享根采用批次收敛，主核仍集中选择和回收，尚未实现冻结核心 §9 的独立决定区、事件区、定向 TLB 失效、跨代迁移及通用多核服务并行。结果只证明这一受限路径。

## AArch64 EL1

在 `577eb54` 的独立副本上加入 AArch64 调度适配。QEMU virt 使用 GICv3、Cortex-A72 和 2048 MiB。每个辅助核在启动确认前设置本地定时器和重分发器，从空 TTBR0、ASID 0 进入用户态。返回路径恢复 TTBR0，完成本核 TLBI ASIDE1、DSB ISH、ISB，恢复 VBAR 后才交回帧。每次派发前还在目标核失效本地指令缓存。主核保留原 PAN 条件下的 ASID 1 路径。辅助核在切换前后核对 EL1、空低根、向量基址与 DAIF。此路径仅在 EL1 启动，使用原有任务向量。

[十二轮证据](aarch64.json)采用和 AMD64 相同的线程数、汇合、锁、浮点加法与检查次数。每轮对照线程专属 TPIDR_EL0、线程局部数据和 FPCR 舍入模式。表中各列均取三轮中位数，计量口径同上。使用不同指令和不同 ABI，倍数只在本架构内比较。

| vCPU | 来宾耗时 ms | 相对单核倍数 | 回收耗时 ms | 区间重叠 ms |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 1323.43 | 1.000 | 0 | 0 |
| 2 | 995.34 | 1.330 | 92.02 | 500.03 |
| 4 | 872.47 | 1.517 | 108.31 | 279.43 |
| 8 | 784.20 | 1.688 | 105.28 | 277.13 |

[四核映射复用试验](remap.json)由八个线程读取同一虚拟地址的一页代码和一页数据。主线程只在全部读者结束上一代后解除映射，插入具有不同内容的额外分配，再于原地址重新建立两页，先写入当代指令及数据，随后分别降权为 RX 和 R。每个读者每代执行 120000 次调用并核对数据，连续 8 代全部通过。辅助核完成 275 次派发、253 次计时抢占。试验覆盖换页后旧虚址的行为。没有记录每一代的物理帧号，也没有在用户代码仍运行时强制撤销页表。

使用 clang、LLD 和 AArch64 的 Alpine probe-sysroot 静态链接。构建镜像和测试使用同一份源码。原始目录包含逐轮串口记录。

```sh
work=$(mktemp -d)
glenda --offline --config aarch64-alpine image --release --dev-slice --image-dir "$work/image"
python3 -B tests/smp/run.py --arch aarch64 --image "$work/image/glenda.img" --report "$work/live"
python3 -B tests/smp/run.py --replay "$work/live" | cmp - "$work/live/summary.json"
python3 -B tests/smp/negative.py "$work/live"
python3 -B tests/smp/remap.py --image "$work/image/glenda.img" --report "$work/remap" > "$work/remap.json"
python3 -B tests/smp/remap.py --replay "$work/remap" | cmp - "$work/remap.json"
```

## RV64 实测

八个静态 musl pthread 执行相同的浮点累加、锁竞争和主动让出。每个线程保存自己的 `tp`，设置 `frm` 并在每轮复查线程指针、TLS 标记和舍入模式。OpenSBI 可以选择不同的启动 hart，调度器使用逻辑 CPU 索引分配任务。每个辅助 hart 独立设置 SBI TIME，在返回时关闭本地计时器并检查陷阱向量、`sscratch` 和中断与浮点状态。

辅助 hart 在执行前安装 Sv39 用户根并执行本地 `sfence.vma` 和 `fence.i`，退出时恢复内核根并再次执行 `sfence.vma`，然后才报告完成。调度核收齐所有完成回执后处理系统调用和页表修改。四核[重映射记录](riscv64-remap.json)覆盖 8 个线程和 8 代同址数据及指令页。每代各线程执行 120000 次采样。辅助 hart 完成 272 次任务，其中 250 次因计时器返回，峰值为 4 核。

[三轮原始摘要](riscv64.json)来自 QEMU TCG 的 `virt,acpi=off` 和 `rv64`。每轮按 1、2、4、8 核串行运行。计时覆盖来宾创建线程到全部 join 完成的过程。结果仅反映这一仿真负载。

| 核数 | 并发峰值 | 中位耗时（秒） | 相对单核 |
| ---: | ---: | ---: | ---: |
| 1 | 1 | 1.3188 | 1.00× |
| 2 | 2 | 1.1422 | 1.15× |
| 4 | 4 | 0.8845 | 1.49× |
| 8 | 8 | 0.7834 | 1.68× |

## RV64 复现

准备 `target/alpine/riscv64/base.ext4`、`target/alpine/riscv64/probe-sysroot`、clang、LLD、debugfs 和带 OpenSBI 的 QEMU。保留报告目录中的输入摘要与串口日志用于独立回放。

```sh
work=$(mktemp -d)
glenda --offline --config riscv64-alpine image --release --dev-slice --image-dir "$work/image"
python3 -B tests/smp/run.py --arch riscv64 --image "$work/image/glenda.img" --report "$work/live" --rounds 3 --min-memory-gib 11
python3 -B tests/smp/run.py --replay "$work/live" | cmp - "$work/live/summary.json"
python3 -B tests/smp/negative.py "$work/live"
python3 -B tests/smp/remap.py --arch riscv64 --image "$work/image/glenda.img" --report "$work/remap" > "$work/remap.json"
python3 -B tests/smp/remap.py --replay "$work/remap" | cmp - "$work/remap.json"
```

## LoongArch64 Linux Persona

在 QEMU 11.2.0 TCG 的 `virt,acpi=on`、`la464` 和固定 UEFI 固件上测试。加载器从 MADT 的 Core PIC 记录选择启用的 CPU。仅在识别到 QEMU 和对应 PCI 配置窗口时才尝试多核启动，其他固件保留单核。主核用 IOCSR 邮箱和 IPI 逐核唤醒。每个辅助核检查 CPUID、私有栈、页表和异常入口，实际接收一次本地定时中断，再完成两种远程 Call。主核收到确认后清除启动参数和临时页表根。

Linux 线程由共用调度器发放单次执行许可。PGDH 保留内核映射，PGDL 在每次用户执行前后切换并刷新本核 TLB。辅助核返回时核验内核页表、异常向量、KS0、浮点扩展使能和定时器状态，然后发布执行结果。末次停止会等待各辅助核确认已屏蔽定时器，再继续刷新磁盘和回收环境。用户态测试跨抢占检查 TP、TLS、FCSR 舍入模式和浮点累加值。该路径只覆盖共享用户页表的并行窗口，空闲核靠本地定时器定期检查许可。本组未验证物理机、多节点或热插拔。

[三轮原始计数与摘要](loongarch64.json)采用本页相同的 pthread 工作量。下表倍数以同组单核中位数为基准，辅助核计时抢占次数按轮列出。

| vCPU | 中位毫秒 | 倍数 | 三轮辅助核计时抢占 |
| ---: | ---: | ---: | ---: |
| 1 | 1390.29 | 1.000 | 0、0、0 |
| 2 | 1113.96 | 1.248 | 71、67、70 |
| 4 | 916.56 | 1.517 | 152、155、152 |
| 8 | 808.21 | 1.720 | 227、236、212 |

[四核重映射](loongarch64-remap.json)中，八个线程分别在八代映射的同一地址读取数据并执行返回对应代号的两条指令，每代检查 120000 次。发布者等待全部线程完成当前代才回收旧映射。回放负例共 18 项，包含辅助核根地址、CPUID、定时中断、私有栈、启动回收和退出确认的篡改。

准备 `target/alpine/loongarch64/` 的基础卷与 musl sysroot、仓库固定的固件、clang、LLD、debugfs 和 QEMU 后运行以下命令。

```sh
work=$(mktemp -d)
glenda --offline --config loongarch64-linux image --release --dev-slice --image-dir "$work/image"
python3 -B tests/smp/run.py --arch loongarch64 --image "$work/image/glenda.img" --report "$work/live" --rounds 3 --min-memory-gib 7
python3 -B tests/smp/run.py --replay "$work/live" | cmp - "$work/live/summary.json"
python3 -B tests/smp/negative.py "$work/live"
python3 -B tests/smp/remap.py --arch loongarch64 --image "$work/image/glenda.img" --report "$work/remap" > "$work/remap.json"
python3 -B tests/smp/remap.py --replay "$work/remap" | cmp - "$work/remap.json"
```
