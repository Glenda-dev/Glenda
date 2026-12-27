# thread_zone_startup 与内部线程归还

[两次启动](thread-zone-report.json)使用 [共同配置](common.md)、
基础 FP/SIMD、user 管理和 TCG 指令计数。VHE 调用 5114 次、托管
调用 3035 次。栈写入深度分别为 3376 与 3232 字节。托管端核对了
3016 次 SP 和 TLS，留出首次返回前的 1 次 IRQ，随后 55 次 IRQ 的
栈标记均完整。每条路径有 25 个 B 任务完整 NEON 样本。

`tools/xnu/startup.py` 选取原来的 ZALLOC 第四级
`thread_zone_startup` 描述符。由 XNU 的启动序列调用它建立
`ZONE_ID_THREAD`，按原生 `struct thread` 大小准备有限后备。
启动页池由 26 增至 27 页。此配置没有 BSD uthread 尾部。
`thread_create_internal` 为两个任务从该 zone 取得不同线程，
再按上游模板初始化。移植代码仍以显式续执行保留各自的
PCB、thread_ro 和任务状态。

创建和释放要同时核对 zone 的在用数量与槽位分配状态。
两任务的在用数量依次为 0、1、2、1、0。退役要求线程已停，
账本、映射与 thread_ro 已分离，旧槽位不再有效。启动承载者
仍是 `thread_bootstrap` 返回的初始线程，未交给 BSD 守护进程。
