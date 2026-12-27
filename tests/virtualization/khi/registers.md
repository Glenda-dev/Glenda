# ARM64 续执行寄存器

两个任务用 x19 记录执行轮次，x20 记录线程 ID，x21 记录 TLS 的逻辑值。
首次执行检查 x22 到 x28 全零，再按寄存器号、线程与任务进度写入不同值。
阻塞、抢占和恢复前后，检查这些值经过 XNU 的 ARM_THREAD_STATE64
转换，挂起时 PCB 内的 x0 到 x28 全清，恢复后逐个匹配。
B 的量子耗尽时，单独修改其副本的 x28 必须失败。即使两任务逻辑 PC
和 SP 相同，也不能交换保存区。

这些值属于 XNU 逻辑状态。续执行不需要保存原生返回链，故要求
x29 与 LR 为零。额外对两任务各自的状态副本分别设置 EL1 模式、
非零 x29、LR、FAR 和 ESR，每次都要求 KERN_NOT_SUPPORTED。
没有实际写入宿主异常状态。启动时只接纳无调试状态的
`machine_thread_inherit_taskwide` 分支，不加载调试寄存器。
保留对 SME、PAC、物理线程指针和任意用户上下文的限制。

[固定步进记录](registers-report.json)使用 970f6f4 归档的 UEFI 测试树
和更新的 XNU 构建及检查器，采用[共同配置](common.md)、
`KHI_SIMD=1`、user 管理。VHE 和托管分别有 5114 和 3035 次调用。
两次都记录 A 恢复一次、B 恢复两次，常驻栈写入深度分别为
3376 和 3232 字节。

## Mach 线程状态接口

[内核管理复测](machine-state-report.json)保留相同配置，改由
`machine_thread_get_state` 和 `machine_thread_set_state`
处理 ARM_THREAD_STATE64。每轮先传入少一个自然字的计数，
核对 KERN_INVALID_ARGUMENT、读取目标全零和写入前的 x0 到 x28
保持全零，再用准确计数完成转换。VHE 与托管分别完成
5114 和 3035 次调用。

临时构建在原有分派器入口限制状态种类，避免接入调试和平台分配。
保留上游版本用于完整启动依赖清点。两个状态转换函数可由 Clang
内联，构建在链接前检查定义，链接后检查两个分派器可达。
