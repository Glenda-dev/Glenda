# 内核 Go 运行时接线现状

本文记录 [Go 运行时 v1 设计](../design/KERNEL_GO_RUNTIME_V1.md) 的实现边界。下述验证使用离线 LLGo NewGen dev 快照 `36993b18d86e4b77221249972831fdeec2773038`。在线解析新版本后必须重新执行检查。

## 可复核的入口

在已准备 Rust 裸机目标、Clang、LLVM、LLD、QEMU 用户态模拟器和 LLGo 离线源的宿主执行以下命令。

```sh
cargo test --frozen -p glenda-go-runtime
tools/llgo/resolve.sh --offline
GLENDA_TEST_ARCHES="riscv64 aarch64 x86_64" tools/llgo/test.sh
```

`tools/llgo/test.sh` 为每个目标生成独立的 `target/llgo-test/<arch>/probe.ll`，编译选项包括 `-O2 -gc precise -coro stackless`。该脚本也由 xtask 的测试路径调用。每个架构需要对应的 `qemu-<arch>`。测试使用静态可执行文件，无需系统镜像或来宾数据卷。原有 execution 入口测试以及 ARM64 的 CRC32C 检查继续独立运行。

### 编译与链接

1. [探针源文件](../../tools/llgo/testdata/probe.go) 的 `Receive(p)` 计算从通道接收的值与 `*p` 之和。参数必须跨挂起点存活。
2. [准入检查](../../tools/llgo/check_frame.py) 从实际 IR 读取帧描述、指针位图、槽写入、挂起状态和三个参数的恢复约定，检查帮助函数签名。[变异测试](../../tools/llgo/test_frame.py) 逐项改变分配大小、根位图、指针偏移、恢复调用约定、帮助函数签名和隐式导入，任一变异被接受即失败。
3. LLVM 可消除未引用的类型资料。[链接脚本](../../tools/llgo/receive.sh) 通过 `checked.ll` 增加一个指向原始位图的常量引用，并在测试专用的 `entry.o` 中公开原本私有的恢复符号。编译器生成的指令保持原样。`receive.o` 必须满足精确的未定义符号集合，最终 `check-receive` 必须具备对应目标的 ELF 头和全部规定符号。运行时再次读取最终链接的位图，要求值为 `0x09`，即 Child 与参数槽。
4. [单载体 ABI 夹具](../../tools/llgo/testdata/receive.rs) 链接实际 Rust 运行时、LLGo 入口和内部恢复函数。它提供测试进程独占的 TLS、受控通道事件以及三个参数的子恢复回调。空指针异常和外部展开会让进程失败。这个夹具没有实现通用 Go 异常处理。

### 从挂起到释放

[Executor](../../runtime/go/src/lifecycle.rs) 持有有界且地址稳定的帧池和任务表。[接收适配器](../../runtime/go/src/lifecycle/receive.rs) 为一次调用预留两个互不重叠的槽。即时成功时两个槽均保持空闲。挂起时，通道帮助函数写入终端子帧，LLGo 写入父帧，Rust 分别核对两个恢复入口、状态、标志、子帧地址和参数。任务表独立保存子帧与参数身份，防止同一实例中两个任务的有效帧互换。

探针先调用编译器生成的全局根登记函数。父帧分配期间，它核对 TLS 中的子帧及编译器写入的影子根，并将实际内部指针交给[全停顿参照收集器](../../runtime/go/src/collector.rs)。挂起后由任务表持有根，再清理 TLS 暂存引用。恢复前重新检查帧对与等待凭据。第一次事件使子恢复返回 1，保留原帧并产生新的等待凭据。第二次事件返回 0，LLGo 解开父子链接、调用一次释放帮助函数，读回参数并写出结果。Rust 在影子根弹出后回收两个槽。输入 31 和 11 的即时与挂起路径均须返回 42。旧等待、重复事件、跨代任务、错误的帧地址和未解链的完成均有拒绝检查。

## 可卸载的内核诊断模块

在已备妥三种架构的 QEMU、EDK II 固件和离线构建工具的工作目录执行以下命令。诊断使用独立 ESP，无需连接 Alpine 数据卷。

```sh
cargo xtask --offline go-diagnostic
python3 -B tests/boot/go_runtime.py --output target/reports/go-runtime
python3 -B tests/boot/go_runtime.py --review target/reports/go-runtime
```

输出目录必须尚未存在。`--review` 从现有镜像和串口记录离线复核。省略两个参数时只检查产物。若构建位于隔离树，为两个检查命令指定 `--target /path/to/tree/target`。启动脚本按 ARM64、RV64、AMD64 顺序运行，每次一台单核 2 GiB 虚拟机。Linux 宿主的 MemAvailable 低于 5 GiB 时等待。

[构建脚本](../../tools/llgo/diagnostic.sh) 将同一份 LLGo IR 与 [C ABI 转发层](../../tools/llgo/testdata/diagnostic.c) 链接成只导出 `glenda_entry` 的独立静态 PIE。三个模块切片位于 `target/go-diagnostic/<arch>/module.elf`。打包使用各架构原有 `*-uefi-base` 内核和加载器，输出 `target/image/glenda-go-diagnostic/debug/universal/glenda.img`。测试函数与恢复函数仅在模块中。签名域 `Glenda/1/7/kernel/go-receive-v1` 绑定内核与模块容器摘要。角色只允许 ID 2、内核模式、单个模块且无常驻绑定。不能把这个签名用于普通叶模块或常驻服务。

[正式叶加载器](../../kernel/arch/src/leaf.rs) 校验签名和模块散列，按机器类型选择切片，重定位并建立临时 W^X 映射与独立保护栈。[内核载体](../../kernel/arch/src/leaf/receive.rs) 先确认模块的私有恢复入口落在可执行段内，再进入 Rust 执行器。TLS、影子根、通道事件和帧池归第一颗启动 CPU 所有。挂起后控制权回到内核，后续恢复重新从受保护栈进入模块。运行时在父帧分配时检查内部指针根，等待期间从任务表重新枚举它。活跃任务阻止排空，重复通知被拒绝。完成后断开模块全局引用，恢复原页表并清空整个临时区域。

[验收脚本](../../tests/boot/go_runtime.py) 对照实际 ESP、普通基础内核及三个模块 ELF，检查每份日志中以下事件各出现一次且顺序正确。

```text
GLENDA:GO_IMMEDIATE result=42
GLENDA:GO_SUSPEND frames=2 unload=busy
GLENDA:GO_RESUSPEND roots=1
GLENDA:GO_RETURN result=42 release=1
GLENDA:GO_DRAIN
GLENDA:MODULE go-receive
GLENDA:UNLOAD go-receive
```

还须观察签名准入和卸载后的用户态 IPC 与 `GLENDA:PASS`。三架构最终串行验证使用同一张 ESP，SHA-256 为 `3c7f2ec8d95e1fc2a61dc8f57980542747dd1898a93c458835b74bfe60194726`。在同一隔离工作目录中另行构建普通三架构 UEFI 媒体，三个架构的 kernel.elf 各自与基础版本逐字节相同，两份内核 FatELF 的 SHA-256 均为 `86288e8f9219c03d80f8bc902b2d45f67c6c77e3cb4332b9b3b735d6908f91e7`。该摘要属于本次独立开发密钥及构建输入。重新生成密钥会改变结果。报告记录各架构串口及镜像散列，离线回放可检查它们的一致性。报告本身没有独立签名。

## 后续接线

[内核启动](../../kernel/arch/src/platform.rs) 的 `GLENDA:GO_RUNTIME_CHECK` 仍只表示 Rust 状态机自检通过。[常驻服务支持](../../runtime/go/leaf.rs) 仍使用受控网关与有限检查助手。诊断模块使用固定的单载体与标量通道事件，未将通用协程调度引入常驻服务。推广前还需要按模块代次登记每个函数、帧图、全局根和回调，引入真实多载体所有权与等待结算，将所有存活引用纳入统一暂停、并发屏障和卸载协议。

| 设计向量 | 当前已验证范围与缺口 |
| --- | --- |
| G1 | 单个 Receive 的真实 IR、目标对象、最终符号及位图。尚无任意函数的模块级准入。 |
| G2、G3 | 两层帧、再次挂起、一次性事件和返回。尚缺多级 Go 调用、defer、select、跨 M 与真实 IPC 结算。 |
| G4 | 静止快照、内部指针、精确位图与根交接。尚缺并发标记及写屏障。 |
| G5、G7 | 没有暂停保底调度或生产性能验收数据。 |
| G6 | 诊断模块实际排空和卸载，宿主单测拒绝旧代等待。尚缺反复热重载以及模块回调和类型读者的完整卸载验证。 |
| G8、G9 | 尚未在生成的 Go 执行路径验证 KHandle 与 Direct Dispatch。 |
| G10 至 G13 | 尚未接入跨服务同步调用的主体切换、实际栈容量检查、嵌套退出和故障恢复。 |
