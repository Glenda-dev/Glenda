# Go SMP 服务门等待对照

使用同一份 Go SMP 基准镜像和固定工作量。每次启动显式选择一种服务门策略，时钟和队列选项在整组测量中固定，关闭本地续跑。按架构、核数和轮次轮换顺序。选择三种策略时，三轮可让每种策略各占一次首位。

~~~sh
python3 -B tests/gonative/service.py --image "$image" --arch riscv64 loongarch64 --cpus 4 8 --clock local --queue checked --service spin fifo park --rounds 3 --min-memory-gib 4 --report "$out"
python3 -B tests/gonative/service.py --replay "$out"
python3 -B tests/gonative/service_test.py --replay "$out"
~~~

必须包含 spin 和至少一种候选策略。可选 2、4、8 核。报告目录必须尚不存在。每个 ARCH-N-POLICY-ROUND.log 对应一次独立启动。inputs.json 记录探针、镜像和固件散列、QEMU 版本与测量计划。重放按计划重读全部原始日志，重算 summary.json 并逐字节比对，无需启动来宾。若只需验证解析器，也可传入一份已有完整 INFLIGHT 记录的旧队列日志。此模式只在内存中插入模拟策略计数，不产生测量证据。

~~~sh
python3 -B tests/gonative/service_test.py --fixture "$old_queue_report/riscv64-8-checked-0.log"
~~~

## 计数和比较

沿用 bench_queue.py 的应用校验、工作线程交集证据、队列和时钟核账，逐核要求 NATIVE_INFLIGHT。NATIVE_SERVICE 仅允许出现在进程退出与 Native 最终退出之间。entries 必须与同核 NATIVE_GATE 及各方法之和相等，不计最后的退出汇合。contended 是遇到竞争的访问次数，parked 是其中实际调用过 wait_notification 的访问次数，waits 是该等待函数的调用总次数。单次访问可重复睡眠。spin 与 fifo 的后两项必须为零。若 park 的 parked 为零，这次测量未观察到实际停驻。

每条原始运行保留线程、工作量、方法和时钟证据。comparisons 按架构、核数、时钟、队列和策略分组。CPU 计算与 JSON 请求分别以固定工作量除以用时中位数得到每秒吞吐。vs_spin 是同组 spin 用时中位数除以当前策略用时中位数，大于 1 表示吞吐提升。overlap_runs 只计采样证明工作线程确有执行交叠的轮数。

by_cpu 分核汇总，totals 汇总全组。wait_ns、hold_ns 来自各核门等待和持有时钟，按每次启动的频率折算后累加。max_wait_ns 与 max_hold_ns 分别取单次等待与单次持有的最大值。idle_ipi 与 user_ipi 是处理器在等待和用户执行路径实际接收的 IPI 次数，可能有合并或其他来源。计数覆盖进程全程，包括启动、GC 与退出，不能将门等待相加当作 JSON 的墙钟用时，也不能从 IPI 数推断唤醒次数。
