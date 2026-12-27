# 内部任务运行前的 XNU 初始化

在 `thread_init` 之后，适配的 `kernel_bootstrap` 按上游顺序执行
`restartable_init`、[mach_init_activity_id](activity.md)、
`host_statistics_init` 和 `exception_init`。构建直接编译
`host.c` 和 `exception.c`，为后者使用 MIG 产生的内核客户端接口。
`restartable.c` 的私有表在其编译单元内检查。

交给 A 和 B 前，要求 release 版的 16 个可重启范围散列桶首尾都指回
自身，主机统计一秒窗口等于 KHI 时钟频率，异常初始化只查一次
`-panic_on_exception_triage` 且未启用此选项。任一检查失败即中止。
未开放用户范围注册、主机统计请求或异常端口派发。

仍跳过 workqueue、turnstile 和页工作线程初始化。没有执行完整
`kernel_bootstrap_thread`、`load_context` 或多核调度器服务。
完整启动依赖清点仍含缺少的平台和 BSD 接口。

[基线记录](late-startup-report.json)使用 970f6f4 归档的 UEFI 测试树，
单核 AArch64、kernel 管理、正式四架构介质和固定步进，不启用扩展
配置。VHE 完成 715 次调用，托管完成 762 次。两条路径均运行 XNU
双任务和退出检查。托管另有 4 次外部 SVC。
