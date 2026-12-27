# ARM64 内部任务的续执行状态

按[同字节配置](common.md)重新构建 Mach 载荷。链接检查要求来自 xnu-12377.121.6 的 `osfmk/arm64/status.c` 中两个转换函数实际可达。

* 任务 A 进入磁盘等待、B 等待量子到期及 B 重新加入 DualQ 时，机器层调用 `saved_state_to_thread_state64` 将各自 PCB 的通用寄存器状态写入私有 `arm_thread_state64_t` 记录。后续入口、逻辑 SP、x19 续执行次数、x20 上游线程号、x21 逻辑 TLS 内容均须匹配。随后把 PCB 的 x0 至 x28 清零。
* B 的量子到期时两份记录同时存在，逻辑 SP 和续执行地址相同。使用另一任务的记录必须双向匹配失败。只有原任务能通过检查并恢复。机器层先检查 PCB 通用寄存器仍为零，再由 `thread_state64_to_saved_state` 恢复，逐一核对寄存器、FP、LR、SP、PC 和 CPSR，并清空已使用的记录。
* A 恢复一次。B 在量子到期处理和下一次调度时各恢复一次。退出要求没有挂起的寄存器记录。宿主对 B 的非合作计算区间的物理中断采样见[硬件说明](hardware-sample.md)。

转换只处理内部任务的逻辑状态，未更改宿主真实 SP、寄存器基址、异常向量或中断屏蔽。此配置继续拒绝需使用 PAC、非默认 FP/SIMD 或额外 CPU 的上下文。

[固定步进结果](context-report.json)来自四架构 release 介质和 kernel 管理部署。两次启动都出现 `ARM_THREAD_STATE64 bank cleared restored A=1 B=2`，控制序号均为 65791。采样结果与逻辑寄存器恢复次数分别记录。
