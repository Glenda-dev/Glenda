# XNU 线程启动和首次入队

A 和 B 创建时先完成 PCB、逻辑映射和 TLS 初始化。承载者按任务列表锁、
线程控制锁的顺序取得独占权，再由 `thread_start` 调用 `clear_wait`。
初始线程带等待状态但尚未进入任何等待队列。上游检查状态后通过
`thread_go`、`thread_unblock` 和适配的 `thread_setrun` 加入 DualQ。
每个线程再次执行 `clear_wait` 都必须返回 KERN_NOT_WAITING。
持有线程调度锁时核对 started、TH_RUN、所选 CPU 与实际队列归属。

B 从完成 FIFO 唤醒 A 时，先验证等待与唤醒状态，再在调度锁下调用
`thread_go`。入队只允许当前单 CPU 上未绑定、未入队的分时线程，
拒绝调度代次已变化、需要重新计算优先级的情况。当前配置没有
其他处理器可选，不能进行远程移交、负载均衡或多处理器抢占。

调试时发现启动还需要任务列表锁，以及 `thread_setrun` 对
可用核心锁未被占用的断言。后者只对该锁检查实际锁字节。
没有跳过断言。临时构建还保留上游源文件供完整启动依赖清点。

[固定步进记录](thread-start-report.json)沿用[活动 ID 测试](activity.md)
的 kernel 管理配置。VHE 完成 5114 次调用，托管完成 3035 次，
每条路径都完成双线程启动、阻塞与重入队、AST 抢占和双线程回收。
