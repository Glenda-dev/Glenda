# ARM64 内部任务的续执行状态

按[同字节配置](common.md)重新构建 Mach 载荷。链接检查要求来自 xnu-12377.121.6 的 `osfmk/arm64/status.c` 中两个转换函数实际可达。

* 任务 A 进入磁盘等待、B 等待量子到期及 B 重新加入 DualQ 时，机器层调用 `saved_state_to_thread_state64` 将各自 PCB 的通用寄存器状态写入私有 `arm_thread_state64_t` 记录。后续入口、逻辑 SP、x19 续执行次数、x20 上游线程号、x21 逻辑 TLS 内容均须匹配。随后把 PCB 的 x0 至 x28 清零。
* B 的量子到期时两份记录同时存在，逻辑 SP 和续执行地址相同。使用另一任务的记录必须双向匹配失败。只有原任务能通过检查并恢复。机器层先检查 PCB 通用寄存器仍为零，再由 `thread_state64_to_saved_state` 恢复，逐一核对寄存器、FP、LR、SP、PC 和 CPSR，并清空已使用的记录。
* A 恢复一次。B 在量子到期处理和下一次调度时各恢复一次。退出要求没有挂起的寄存器记录。宿主对 B 的非合作计算区间的物理中断采样见[硬件说明](hardware-sample.md)。

转换只处理内部任务的逻辑状态，未更改宿主真实 SP、寄存器基址、异常向量或中断屏蔽。此配置继续拒绝需使用 PAC、非默认 FP/SIMD 或额外 CPU 的上下文。

[固定步进结果](context-report.json)来自四架构 release 介质和 kernel 管理部署。两次启动都出现 `ARM_THREAD_STATE64 bank cleared restored A=1 B=2`，控制序号均为 65791。采样结果与逻辑寄存器恢复次数分别记录。

## 普通 TCG 时钟与外部线程交接

沿用相同两份 KHP1 和四架构 release 介质，按[共同启动配置](common.md)的检查命令移除 `--links --icount`，改用 `--placement user --move-probe`。两轮分别以 taskset 选择当时较空闲的四个核，允许集合为 58,59,61,66 和 64,24,29,56。没有独占 CPU 或修改原有预算。

[第一轮摘录](context-timers.json)的硬件启动通过。托管启动完成外部线程从 CPU 0 到 CPU 1 的交接，第二个文件客户端收到 Timer 后停止。计数频率 62500000 Hz，start=939621750，deadline=940246750，observed=940304393。停止后读数距开始约 10.92 ms。用与日志摘要相同的客户端 ELF 反查，PC 0x20001e10 位于 glenda_native 的 Boot::parse 中。该位置和返回后的读数无法单独确定耗时原因。

[第二轮报告](context-ordinary.json)包含完整的硬件与托管启动。两种入口在 B 的计算区间分别采到 13 和 12 次物理定时器中断，均恢复寄存器并完成退出。托管路径的外部 EL0 线程完成 0523 停止和 0524 交接，Mach 内部任务仍在单个逻辑 CPU 上运行。这次通过未消除第一轮观察到的计时波动。

## 默认配置

[默认双入口结果](context-default.json)使用未指定任何 KHI 选项的 `tools/xnu/build.sh`，启动命令只指定 `--glenda`、`--offline --release --icount --placement kernel`、超时和报告目录。四架构介质上两个入口均完成 ARM64 状态转换及私有 IPC 引用检查，协商值 31，控制序号与两个索引均为 286。硬件交接与恢复各 798 次。托管执行取得 1399 次许可，其中 29 次在受信代码内被中断。未启用专用计算区间标记，不能由此断定中断发生在哪一个任务中。另用本次镜像执行了 `GLENDA_KHP="$out" go test -race -count=1 ./services/virtualization/chimera/...`。
