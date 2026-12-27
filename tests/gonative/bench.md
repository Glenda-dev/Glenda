# 原生 Go 固定工作量基准

使用 go-smp-v1 和 unix-v1 测试根，按架构编译 init，装配成四架构静态镜像。引导器默认顺序启动单台来宾，基于实际 CPU 数检查 Go 的初始 P 数，使用相同数量的锁线程 goroutine。每次引导的两个阶段使用同一组逻辑线程。

~~~sh
python3 tools/gonative/build.py --smp "$arch" ./tests/gonative/bench "$root/$arch/init"
python3 -B tests/gonative/bench.py --image "$image" --report "$out" --cpus 1 2 4 8 --rounds 3
python3 -B tests/gonative/bench.py --replay "$out"
python3 -B tests/gonative/bench_test.py "$out"/*.log
~~~

已有日志使用 bench.py --inspect，接受 ARCH-N-MODE[-ROUND].log，MODE 为 gate 或 local。多核需要引导参数 glenda.native.overlap=on 以及相应的 glenda.native.clock。单核统一作为 gate 基线。保留原始日志做回放，避免用单次测量推断稳定收益。

| 阶段 | 每次固定总量 | 计时与验证 |
| --- | --- | --- |
| cpu | 128 项，每项 65536 步 32 位整数递推 | 放行至最后一名 worker 完成。按编号取模分配，宿主用独立的仿射变换校验每个分片，最终和 274127134784 |
| json | 1024 个内存事务 | 协调者经有界 channel 分发并收取应答。worker 解码、计算折扣、编码。逐条核对响应原文和唯一请求号。金额合计 2706065，响应共 39358 字节。截止最后一次应答核对和最后一个 worker 完成两者中较晚者 |

启动、预制请求及答案、预热 JSON 和每段前的 GC 不计入用时。JSON 阶段包含通道调度、共同协调者的开销、一次显式 GC 和 1ms 定时器。timer_window_ns 从创建定时器前算到 GC 后读取定时器完成，包含 GC 和调度延迟。GC 次数、累计暂停与分配量取放行前和接收全部完成通知后的进程级差值。JSON 测量涵盖服务流程，不含网络、存储或外部客户端。

报告按架构、时钟模式和阶段汇总用时的中位数与范围。items_per_sec 按中位用时折算，vs_one_cpu 为同架构同阶段单核中位用时除以本组中位用时。缺少单核样本时留空。启动到退出的请求量和门锁计数覆盖整个进程。每段另将内核不同 CPU 的用户执行样本裁到相应逻辑线程的工作区间，给出实际观测到的线程对与最长交叠。内核样本有限，空值代表未取得这类证据，不能据此证明串行，也不能把每对最长交叠累加为总并行时间。
