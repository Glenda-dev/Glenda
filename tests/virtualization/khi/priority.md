# DualQ 的初始线程优先级

`thread_create_internal` 对 A、B 采用 DualQ 原有的
`initial_thread_sched_mode`。两个任务都不同于 kernel_task，
所以新线程使用 TH_MODE_TIMESHARE。初始化经
`sched_set_thread_base_priority`、`thread_recompute_sched_pri`、
`sched_compute_timeshare_priority`、`set_sched_pri`，由 XNU 计算
初始优先级、更新 bucket 和调度参数。接入运行队列前逐项核对
两个线程的请求值、基准值、实际值都等于 BASEPRI_DEFAULT。

仅支持创建中、尚未入队的非当前线程。构建从临时副本移除
当前线程 perfcontrol 回调和在运行中更改优先级的分支，入口检查
拒绝不支持的状态。保留原版文件参与单独的启动依赖清点。
未实现持续负载衰减、运行中调优、远程 CPU 重平衡或实时调度。

[固定步进记录](priority-report.json)沿用[活动 ID 测试](activity.md)
的介质与配置，改用 user 管理。VHE 和托管各完成一次启动，
分别有 5114 和 3035 次调用。两次都完成 A 阻塞、B 唤醒、
定时器触发 AST 抢占、重新入队和最终回收。托管另有 4 次外部 SVC。
