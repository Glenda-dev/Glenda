# task_zone_init 与中断返回栈检查

[两次启动](task-zone-report.json)使用 [共同配置](common.md)、基础
FP/SIMD、kernel 管理和 TCG 指令计数。VHE 5114 次、托管 3035 次
监控调用。两端的 66068 条回复仍得到 `4b846de79e1ece33`。

上游 `task_init` 恢复调用 `task_zone_init`，由原函数计算对齐和对象
步长、建立 `ZONE_ID_PROC_TASK`。单核 KHI 配置没有 BSD proc 前缀。
机器层使用已批准的有限启动内存给该 zone 提供固定后备，将早期页
池从 24 页扩到 26 页。kernel_task 和 A、B 依次取得真实槽位，随后
调用 `task_create_internal`。原有 `task_reference_grp` 的 release
路径执行引用操作，准入检查按实际 task 地址查找分配位。退出时
检查队列、引用与映射均已释放，切断线程到任务的链接，回收后
旧址不能继续作为有效分配。实测在用数量为 1、2、3、2、1。

托管来宾在首次入口设置栈标记。监督者在首次正常返回时识别它，
此后每次中断和正常返回均逐字检查 256 字节。3016 次返回都校验
登记的 SP 与 TLS。首次正常返回之前的 1 次 IRQ 单独记为 warmup，
余下 55 次 IRQ 的标记均完整。未把初始化期间的 IRQ 算作已检查。
这项监督者检查只覆盖托管路径，VHE 来宾仍在自己的直接入口边界
核对标记。
