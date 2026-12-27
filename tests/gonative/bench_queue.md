# Go 基准的 Native 队列对照

沿用 bench.md 的镜像、应用、固定工作量和计时边界。仅在多核启用，显式选择一个时钟模式和一组队列策略，按轮次和核数轮换顺序。比较 ACK 时建议先只选择 gate 与 ack-only。需要检查本地 KICK 时再显式加入 checked。

~~~sh
python3 -B tests/gonative/bench_queue.py --image "$image" --arch x86_64 --cpus 2 4 8 --queue gate ack-only --clock gate --rounds 3 --report "$out"
python3 -B tests/gonative/bench_queue.py --replay "$out"
python3 -B tests/gonative/bench_queue_test.py --clock gate "$out"/*.log
~~~

已有 ARCH-N-QUEUE[-ROUND].log 可用 --clock gate --inspect 一并检查，文件名标明队列策略。每个 CPU 必须报告相同模式，时钟与队列分开校验。单次检查不能凭日志推断镜像相同。报告模式记录镜像和探针散列，重放按清单和原日志重算，独立于 bench.py 的时钟对照报告。

Go 每个 M 一次仅持有一笔请求，每次 KICK 一项，收到结果才 ACK。每 CPU 校验 submit 服务次数等于请求数，无批次。checked 的本地 KICK 发布后仍需进入服务，local_kick 已包含在 kick 中。ack-only 的 KICK 直接走服务，不计入 kick_fallback。

每次本地成功 ACK 都耗尽队列。local_ack 包含直接返回的 direct 和已提交但转入服务检查的 ack_handover，changed 是后者的子集。ack_fallback 表示本地接纳前退回服务。ack_gate 包含这两种服务访问，gate 基线直接进服务，不计回退。总 ACK 等于 ack_gate 与 direct 之和。另校验各方法计数、等待与持锁时间和最大值均能与每 CPU 总账对上。

本地错误必须为零。服务路径使用方法计数和成功执行的 Go 单请求协议核对，内核没有逐个服务 ACK 返回码记录。进程退出没有返回 ACK，其他 M 也可能仍有阻塞或在途请求。exit_gap 是 KICK 减 ACK，必须在 1 与实际 M 总数之间，不能推定其逐线程组成。报告计数覆盖整个进程。vs_gate 是同架构、同核数和同一时钟设置下 gate 与本策略的阶段用时中位数之比，不能据此把全部差异归因于单次 ACK。

## 进程退出与仍在途的调用

调用线程释放执行许可后，可能在等待服务锁时遇到根进程退出。此时内核只在 other 计一次访问，不会重新进入提交、ACK 或读时钟服务。NATIVE_INFLIGHT 每核报告一次。tid 为零表示该核没有此类调用。非零逻辑号在全机终态记录中必须唯一。method 取 1296、1297 或 1031，分别对应 KICK、ACK、ReadClock。published 为 1 表示发送方已本地提交给端点，但还没有拿到服务锁。stale 非零表示遇到未预期的线程身份或生命周期变化，拒绝验收。

每核总 Invoke 次数必须精确等于提交服务、ACK 服务、直接返回 ACK、时钟调用及上述终态调用之和。队列尝试必须等于正常本地接纳、正常提交前回退及明确命中本队列策略的终态调用之和。终态中已发布的调用已计入内核的本地接纳和交接原始计数，报告会单独扣出，不作为成功调用或正常回退。旧日志没有该记录时不补差。退出差额下界还要加上未完成 ACK 的线程数，上界扣除未派发 KICK 和读时钟的线程数。

## 同一队列下的本地续跑对照

使用含续跑开关、在途统计的内核和原有独立 Go SMP 基准。按轮次和 CPU 数轮换同一队列的 off 与 local 顺序。每次启动仍使用相同固件、镜像、时钟、请求数和工作线程。无需改 Go 构建参数。

~~~sh
python3 -B tests/gonative/bench_queue.py --image "$image" --arch riscv64 loongarch64 --cpus 4 8 --clock local --queue checked --resume off local --rounds 2 --report "$out"
python3 -B tests/gonative/bench_queue.py --replay "$out"
python3 -B tests/gonative/bench_queue_test.py --clock local "$out"/*.log
~~~

新日志命名为 ARCH-N-QUEUE-RESUME-ROUND.log。显式对照必须同时选择 off 和 local。可只测一个队列，若使用 gate 队列则时钟须选 local。原无 RESUME 后缀的日志沿用原规则。新旧数据即使混合传入 --inspect 也分组展示。vs_off 为固定架构、核数、时钟、队列下 off 的阶段耗时中位数除以本组中位数。vs_gate 仅比较同一续跑设置。

显式对照两边都需逐核 NATIVE_INFLIGHT。off 不产生 NATIVE_RESUME。local 在关停时逐核报告以下互斥结果，整机必须至少实际续跑一次。

* resumed 表示不归队，在原时间片内签发新的执行许可。
* limit 表示本次返回已是一次续跑的结果，必须归队。每核不得超过 resumed。
* interrupted 表示收到中断通知或进入撤离、关停状态。
* due 表示时间片已用完，或定时轮询到期、进行中。
* ready 表示另有就绪线程。
* service 表示有人在等待服务门。

六项按核求和应等于该核成功本地读钟与直接返回 ACK 之和。尚在途的 KICK、需要服务检查的 ACK 和未完成的读钟均不进入续跑计数。计数覆盖整个进程，阶段耗时仍来自应用内原测量区间。
