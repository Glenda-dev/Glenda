# 从静态 init_thread 交给独立内核线程

`thread_bootstrap` 仍使用 XNU 初始静态线程。后续
`kernel_bootstrap` 经 `kernel_thread_create` 和
`thread_create_internal` 在 kernel_task 中建立正式内核线程。
首个线程走上游 init_thread 复制分支，清除早期 CTID 表项，
从 thread zone 取新对象并取得独立紧凑 ID、只读记录、
IPC 控制端口和线程账本。CTID 表仅在此实例内使用，保留已预留
的零号槽，索引映射固定，未引入外部随机数服务。

DualQ 为内核线程选择 TH_MODE_FIXED，优先级为 MAXPRI_KERNEL。
它使用 kernel_map，不分配用户 PCB。移植层只把当前已核准
64 KiB 常驻栈的基址登记为内核栈和保留栈。
`carrier_load_context` 放下创建者引用，更新活动线程归属并在
原栈上执行一次明确的内核续执行，返回时核对 SP。
续执行建立 A 和 B，两者仍由 DualQ 选取，使用自己的逻辑状态。
暂时的 init_thread 不再接受调度。

每次进入 `glenda_xnu_step` 都检查内核线程、栈、账本和 CTID。
线程 zone 的活动个数依次为 0、1、2、3、2、1，两个内部任务退出
时保留内核线程。最终核对任务表和线程表各剩一个条目，终止队列
与 DualQ 为空。日志中释放的两个账本只统计 A 和 B。
这批测试没有启动 pageout、idle、调度维护或 BSD 守护线程，
未调用平台原生 load_context 或接管宿主 SP、TLS、页表和中断。

[默认配置](kernel-thread-default.json)采用 970f6f4 的 UEFI 测试树、
更新的 XNU 和检查器、kernel 管理和固定步进。VHE 和托管分别完成
715 和 762 次调用，常驻栈写入深度为 1632 和 1504 字节。

[完整基础向量配置](kernel-thread-simd.json)使用相同平台及
[常用开关](common.md)、`KHI_SIMD=1` 和 user 管理。VHE 和托管分别
完成 5116 和 3035 次调用，常驻栈写入深度为 3360 和 3216 字节。
两次都验证了 25 次 B 的 IRQ 样本。

## 内核续执行的时钟服务

从上游 `kernel_bootstrap_thread` 保留 `thread_bind`、
`clock_service_create` 和解除绑定，核对前后处理器归属。
MACH_IPC 启动表恢复 IKOT_CLOCK 注册，`ipc_clock_init` 建立
SYSTEM_CLOCK 内核端口。内核保有的四个端口包括该时钟，
A、B 不持有时钟权利。每次调度前，`clock_get_time` 拒绝空对象，
系统时钟走上游 ARM 纳秒换算并逐项比对 KHI 计数和频率。
该配置禁用日历时钟和物理时钟设备初始化，未接入宿主 RTC。

[固定步进时钟报告](clock-service-report.json)沿用上述 UEFI 测试树及完整
基础向量配置，改用 kernel 管理。VHE 和托管分别完成 5116 和 3035 次调用。
