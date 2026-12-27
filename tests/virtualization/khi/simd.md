# ARM64 内部任务的基础 FP/SIMD 状态

在 [common.md](common.md) 的构建命令前增加 `KHI_SIMD=1`，保留
`KHI_PREEMPT=1`，即可同时验证保存和 IRQ 采样。关闭 SIMD 开关时仍按
原来的一般寄存器配置构建，拒绝非默认扩展映像。没有新增 KHI 特性、
HVC、寄存器字段或用户态扩展种类。

两份任务的 `thread.machine.uNeon` 均指向各自的 ARM64 PCB。
只传输上游 `arm_neon_saved_state64_t` 的前 520 字节，静态检查 32 个
128 位向量、FPSR、FPCR 的大小和偏移。每次承载者进入和退出都检查
实际寄存器。首次装入全零，任务运行期间清除备用副本。阻塞或让出
时从物理寄存器回存，恢复前再次检查所属线程及整份状态，任务终止
时清除 PCB。控制路径用第三组值贯穿切换，恢复并复读后再清零。

| 所有者 | 向量字节 i | FPSR | FPCR |
| --- | --- | --- | --- |
| A | (i XOR 0x35) mod 256 | 1 | 1 << 22 |
| B | (i XOR 0x6a) mod 256 | 2 | 2 << 22 |
| 控制路径 | (i XOR 0x9f) mod 256 | 4 | 3 << 22 |

VHE 沿用原有完整寄存器组保存。KHP1 的真实 EL1 返回入口将监督者
的 32 个 Q 寄存器保存在监督者栈上，并恢复 FPSR、FPCR 与原 CPACR。
两后端在原有 B 运算循环的 IRQ 观察点逐字节检查 520 字节，只记录
匹配次数。检查器要求与该循环内独立采到的中断总数相等。

[四次启动](simd-report.json)使用单 CPU、四架构介质、链接设备和
TCG 指令计数。管理器分别位于 kernel 和 user。此配置仅准入上述
任务和状态。C 仍以 `-mgeneral-regs-only` 编译，最终反汇编审计仅为
两个指定叶函数逐字校验转存指令。SVE、SME、PAC 和任意外部寄存器
映像均未开放。没有执行物理设备上的核间迁移测试。

## 通过 ARM_NEON_STATE64 转交保存区

在[通用寄存器分派](registers.md)的基础上，启用 SIMD 时还保留
`machine_thread_get_state` 和 `machine_thread_set_state` 的
ARM_NEON_STATE64 分支。暂存结构按 Apple ABI 对齐，跨挂起只保留
520 个有效字节。保存时先核对 PCB，读取完成后清空 PCB，恢复时
检查 PCB 尚为空，再写回并清除续执行记录。两种方向都先用少一个
自然字的计数验证拒绝和目标不变。临时结构在离开前清零。
不启用 SIMD 时只保留 ARM_THREAD_STATE64。

[固定步进结果](neon-machine-report.json)使用 970f6f4 的 UEFI 测试树、
更新的 XNU 和检查器、user 管理以及本页完整配置。VHE 有 5116 次
调用，托管有 3035 次。两次各检查了 25 次 B 的 IRQ 样本。
