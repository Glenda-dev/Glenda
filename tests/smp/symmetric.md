# 对称执行与跨核验收

所有 CPU 完成固件、私栈、向量和本地计时器初始化后，进入同一份服务地址空间和同一个 worker 函数。逻辑编号来自启动 CPU 表。启动身份用于建立这张表、加入屏障及退出后返回外层引导栈。普通分发、定时抢占和调用处理都不依据启动身份。最后加入的工作核开始第一次策略调用。

## 分层

- Linux Persona 在已知的进程、等待、信号、优先级和 rseq 状态上选择工作。内核返回已借出的槽位掩码，策略只能提交其余候选。借出的线程在终结前不能被再次发放，只有执行许可的核可以交回其帧。撤销使旧代次失效，迟到回执不能覆盖新帧。
- 每核有私有决策游标、工作收件箱、寄存器、时间片和统计。观察到新工作后可独立返回用户态。处理自愿让出、时间片耗尽、页故障或服务请求的处理器交回不可变回执。任一工作核均可处理。最后结束的用户线程可在任何核上触发关机。
- 每次只允许一个调用链写入受信模块的参数页、服务栈和共享数据窗口。普通处理器本地调用不进入此链。策略按许可给出允许直接完成的操作和 ABI 寄存器，开启跟踪、过滤器、rseq 或首次陷阱时走完整路径。时钟及 CPU 信息只直接写入已经可写的私有普通页。跨页、共享、外部和写时复制映射走通用 VM 路径。同步修改过滤器前，排空旧许可下的本地调用。
- 每个核先发布正在使用的根，再复查准入。编辑者先关闭对应根，向仍在使用它的核发抢占 IPI，等寄存器和地址转换都退出后才动页表或释放帧。并行编辑多个根时使用 64 位单调扩张的保守集合，碰撞时多等同桶的读者。没有明确根的全域操作和共享写回仍执行全体屏障。见[发布与失效验证](vm_publish.md)。普通用户拷贝通过按 ISA 实现的内存访问，不在同时可写的用户内存上构造 Rust 引用。用户数据自身的同步仍由应用负责。
- 借鉴 [Linux v6.18 的定向唤醒与目标运行队列](https://github.com/torvalds/linux/blob/v6.18/kernel/sched/core.c#L3719-L3755)、[地址空间相关的失效范围](https://github.com/torvalds/linux/blob/v6.18/Documentation/core-api/cachetlb.rst#L12-L20) 和 [XNU 的处理器入队与唤醒](https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.121.6/osfmk/kern/sched_prim.c#L4211-L4320)。Glenda 的授权决定由上层发放，运行队列不复制其他内核的优先级策略。

## 异步回执

每核一对有界单生产者、单消费者队列。半边是将执行许可送往指定核的收件箱，另半边交回执行后的帧和统计。调用 Persona 的工作核可变化，同一时刻这两个方向各只有一个逻辑写者。生产者先写入元素再发布可读计数，消费者只在观察到计数后领取。参见 [Linux 环形缓冲区的内存序说明](https://docs.kernel.org/core-api/circular-buffers.html)。发送者无须等待目标核空出回执位置。

服务实例正在使用时，当前核继续执行已经批准的工作。暂时无工作时先发布休眠状态，复查许可和服务实例，再进入本地中断等待。服务实例的持有者按来源轮转，每轮最多处理 `glenda.smp.batch` 份回执，默认 4，范围 1 至 16。退出前释放实例、复查待处理队列并通知需要唤醒的核。紧急撤权、远程停跑和翻译失效独立于普通许可队列。普通用户态、直接调用、每核计时抢占均不持有实例。共享 LLGo 服务仍是单实例，长调用会拖慢其他需要进入同一服务的调用。

进程的任一线程可以发起组退出。清理时撤回组首线程的在途许可，最后到达屏障的 CPU 收回未使用的许可，核对 `issued == posted == received` 以及待执行、待结算和读者计数清零，之后各核才注销 IPI 接收。运行 `python3 -B tests/smp/retire.py --arch x86_64 --image "$IMAGE" --report "$OUT"` 可在固定深度 1 和 2 下测试有并发工作、futex 阻塞和已排队请求的线程组退出。用 `--replay "$OUT"` 复查原始日志。四种架构使用相同的测试参数。

RV64 的 [riscv_hwprobe](https://docs.kernel.org/arch/riscv/hwprobe.html) 使用实际在线集合。各核在进入工作循环前独立采集 SBI 机器身份。标量查询遇到不一致返回全 1，筛选按核求交。扩展只报告本系统已启用且可保存的基线。全地址空间的 icache 发布还会中断该根的活动用户线程。

## 线程归属和在途改绑

每核的工作队列使用 `heapless::spsc`。只有持有 Persona 服务页的调用者可发布已核准的许可，消费者是固定的 CPU。容量包括执行中和等待结算的许可。内核给出有余量的 CPU 集合，Persona 从中选择符合线程掩码的目标。满队列暂时不可选。返回许可必须同时匹配 CPU、线程、槽、根、决定号和期限。时间片从实际执行起扣除，在触发系统调用时用尽额度也会重新选择。

Linux 的 [sched_setaffinity(2)](https://man7.org/linux/man-pages/man2/sched_setaffinity.2.html) 作用于 TID。取值保留逻辑 CPU 编号中的空洞，设置时只保留在线交集。显式空集返回 EINVAL。短输入零扩展，查询按 LP64 字返回长度。fork、exec、pthread 继承原掩码。修改其他线程需要 UID 匹配或 CAP_SYS_NICE。策略对未回收的决定发布撤回编号。对应 CPU 在进入用户态前公布当前决定并复核撤回编号，已在用户态时收到定向 IPI。双方用顺序一致的发布和复查避免丢失通知。调用者只等待该次用户执行结束，队列中已有的系统调用仍须结算。rseq 在出发前采用新目标编号。

`syscalls.py` 将每个线程移到下一个在线 CPU，核对实际 `getcpu`、TLS、TID 和掩码，主动让出并再检查一次。另一个线程连续请求 16 次远端改绑，每次等待目标线程用实际运行 CPU 回执，再发下一次。单核验证保持原位置。日志记录来源和目标，重放时拒绝离线、漏项、错误目标和提前结束。队列深度、本地调用开关和固定工作量方案见[性能对照](bench.md)。

## 实跑

在已有四片 Linux ESP、Alpine 基础卷和 probe-sysroot 的仓库根运行。每个报告目录必须是新目录。以下将四个架构使用同一份只读镜像，另复制独立的根卷。TCG 用于功能、计时方法和相同环境内的相对对照。

```sh
work=$(mktemp -d)
image=target/image/glenda-alpine/release/universal/glenda.img
for a in x86_64 aarch64 riscv64 loongarch64; do
  python3 -B tests/smp/run.py --arch "$a" --image "$image" --report "$work/$a" --rounds 5
  python3 -B tests/smp/negative.py "$work/$a"
  python3 -B tests/smp/syscalls.py --arch "$a" --image "$image" --report "$work/$a-load"
  python3 -B tests/smp/syscalls.py --replay "$work/$a-load" | cmp - "$work/$a-load/summary.json"
  for cpu in 0 3; do
    python3 -B tests/smp/syscalls.py --arch "$a" --image "$image" --cpus 4 --offline "$cpu" --report "$work/$a-off-$cpu"
  done
  python3 -B tests/smp/cpu_views.py --arch "$a" --image "$image" --report "$work/$a-views"
  python3 -B tests/smp/remap.py --arch "$a" --image "$image" --report "$work/$a-remap"
done
```

`glenda.cpu.offline=N` 在进入运行队列之前排除指定逻辑 CPU。它可用于证明无需最先启动的核维持系统进展。排除最后一个 CPU、重复选项和无效编号都被拒绝。此选项仅用于启动时选择，不能替代运行中热插拔测试。

`CPU_WORK` 各字段分别统计实际进入用户态的次数、本地完成的系统调用、进入共享 Persona 的次数、消费的执行决定和真正的计时抢占。IPI 另计入 `CPU_TIME`。每行 `CPU_SPAN` 是单次用户上下文运行区间，验收器要求各核的决策、线程及槽位互异且全体区间相交。交集不代表宿主同时执行的物理指令。历史 `USER_SMP` 的成批汇合统计只用于旧报告复核。

浮点测试固定总工作量。系统调用测试随 vCPU 增加线程数，每个线程循环 128 次，核对独立 TID、TLS、原子序号、真实 getcpu 位图、futex 和结束状态。应按单位时间完成的迭代次数对照后者。共享服务排队时间、虚拟 CPU 退出和实际硬件中断时延必须分开分析。
