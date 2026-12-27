# 上游 thread_init 和独立线程账本

[两次真实启动](ledger-report.json)使用 [共同配置](common.md)、
`KHI_SIMD=1`、user 管理和 TCG 指令计数。VHE 和 KHP1 的调用数分别
为 5114 和 3050，控制回复 66068 条，摘要均为 `4b846de79e1ece33`。
常驻栈的实测写入深度分别为 3360 和 3216 字节，托管路径核对了
3031 次返回的物理 SP 和 TLS，其中 56 次为 IRQ。两条路径均取得
25 个完整的 B 任务 NEON 样本。

适配后的上游 `kernel_bootstrap` 调用真实 `thread_init`，由其执行
机器线程初始化和 `init_thread_ledgers`。移植使用 XNU 的
`ledger_template_finalize`、`ledger_key_lookup` 和
`ledger_instantiate`，从已有固定 VM 区预留非增长的线程账本 zone。
两个线程均通过 `thread_create_internal` 建立各自的账本。创建时校验
账本的实际分配、模板归属、CPU 时间键和无限额度，拒绝两个线程
持有同一对象。退出时验证引用数 1 → 2 → 1，释放后要求原槽已空。

构建在内联前检查上述函数和 `ledger_reference`、
`ledger_dereference` 的可达性。该轮记录了 767 个可达定义，独立
完整入口诊断仍有 513 个待解符号。当前仅验证每线程账本的结构与
生命周期。未启用 BSD 的限额警告回调、每核扩展计数器、task 级
账本或调度中断计费，真实执行预算仍归监督者。
