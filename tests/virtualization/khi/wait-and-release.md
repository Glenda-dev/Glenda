# 等待队列和任务最后引用

这里继续[线程启动和首次入队](thread-start.md)的测试。A 等待块设备完成时，
首次通过 `waitq_init` 建立独占 FIFO，获取队列锁，在
`waitq_assert_wait64_locked` 中由 XNU 持有线程调度锁，记录等待状态与事件。
B 释放 A 的挂起计数后先尝试错误事件，确认 A 仍在等待，再匹配正确事件。
`clear_wait` 调用 `waitq_pull_thread_locked`，使用持锁的队列移除操作。
上游随即执行 `thread_go` 重新入队。再次唤醒同一事件找不到等待者。
检查还覆盖事件清空、FIFO 排空和 DualQ 归属。

当前只接纳私有、IRQ 安全的 WQT_QUEUE，运行许可保证没有并行移除者。
队列锁使用单核本地锁，取不到锁时拒绝操作。没有等待集合、超时、
优先级继承、全局散列或多核票据争用处理。

任务退出经 `task_deallocate_grp` 和适配的 `task_deallocate_internal`
按 3、2、1、0 依次释放引用。剩最后一个引用时核对 VM map、IPC 空间
及终止队列仍存在。最后引用释放前先回收线程。
由 XNU 在任务列表锁保护下摘除终止队列项，进入 `machine_task_terminate`，
再清理 IPC 空间和逻辑映射，归还任务 zone。此配置无 BSD proc、
调试状态、外部引用和重要性捐赠。

[固定步进记录](wait-and-release-report.json)以 970f6f4 归档的
UEFI 测试树及当前 XNU 移植构建，采用[共同配置](common.md)、
`KHI_SIMD=1` 与 user 管理。VHE 5114 次调用，托管 3035 次，
两次都经过 A 等待、B 唤醒、双线程退出和 DualQ 排空。
