# AMD64 Linux Persona 多核试验

本试验在同一来宾运行真实的静态 musl 程序。八个 pthread 共享页表与锁，每个线程分别维护 FS 下的线程局部变量、由 arch_prctl 设置的 GS 基址、独立的 TID 和浮点累加器。全部线程通过原子计数汇合前不再调用系统服务，单核也须依靠计时抢占推进。每个线程在 48 轮中每轮执行 120000 次标量浮点加法，争用一次用户态锁，每 16 轮主动让出并复查 TID。正常结束必须有 384 次受锁保护的更新，浮点结果合计 207360028。父线程完成全部 join 后才打印结果。

## 复现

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

## 结果与口径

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

- 当前只在 AMD64 常驻 Linux Persona 的普通同线程组调度路径使用，最多七个辅助核。远程执行模式、待交付陷阱、非默认优先级、等待、待处理信号、rseq 登记和未完成首次恢复的候选不派发。新增路径没有扩展 Linux CPU 拓扑、亲和性或 rseq ABI。
- 主核串行处理系统调用、信号与页表修改。辅助核持有一份独占的执行帧，切回内核 CR3 并交回后才允许修改共享页表。写时复制留到该批全部退出后。待处置的系统调用和异常随线程保存，下次被选中时先交付再恢复用户执行。
- 每核有单项收件区、单调决定号和本地中断，空闲时每毫秒复查。当前共享根采用批次收敛，主核仍集中选择和回收，尚未实现冻结核心 §9 的独立决定区、事件区、定向 TLB 失效、跨代迁移及通用多核服务并行。结果只证明这一受限路径。
