# 内核 Go 运行时接线现状

本文记录 [Go 运行时 v1 设计](../design/KERNEL_GO_RUNTIME_V1.md) 的实现边界。下述验证使用离线 LLGo NewGen dev 快照 `36993b18d86e4b77221249972831fdeec2773038`。在线解析新版本后必须重新执行检查。

普通产品在线构建解析一次 dev 头，离线构建使用缓存中最近一次通过解析器校验的产品快照。设置 `GLENDA_LLGO_REV` 可在两种模式下指定完整的 40 位小写提交哈希。离线缺少相应来源归档或校验信息时直接报错。初始审定快照使用仓库内固定的 SHA-256，自托管 stage0 保留独立的清单和二进制核验。

`go-diagnostic`、`go-chain-diagnostic` 及独立 Receive 探针只使用上述审定快照。可先运行 `tools/llgo/resolve.sh --online --diagnostic` 准备离线输入。这条命令保留普通产品的版本选择。execution 入口和常驻服务仍按普通产品的编译器版本测试，Receive 探针单独链接，审定结果不外推至新版本。

用 `tools/llgo/test-resolve.sh` 离线检查版本选择和错误路径。准备好产品编译器后，运行 `tools/llgo/test-resident.sh` 检查 Linux persona、storage 和 ext4 的宿主单测与三架构常驻链接，无需启动虚拟机。NewGen `5ef8a76ac996d95aeea8295bf90e290412a5b481` 为大数组值遍历引入堆分配，因此 AIO 按数组指针遍历。该版本为 `unsafe.Slice` 生成的长度和空指针异常调用进入常驻运行时已有的同步故障路径。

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

### 复用叶运行时目标文件

[构建图](../../tools/xtask/src/build.rs)在单次 Ninja 调用内给同一架构、同一编译参数的 LLGo 模块共用一个 [Rust 运行时目标文件](../../tools/llgo/leaf.sh)。ARM64 和 [AMD64](crc-amd64.md) 的 ext4 与 storage 另用包含 CRC32C 支持的版本。execution 和 C++ 驱动不依赖它。每次只为选中的变体重新编译，成功后原子替换。单独运行模块脚本时仍编译私有对象。串行构建 `GLENDA_BUILD_JOBS=1` 还会实时输出网络栈、内核和加载器的 Cargo 进度，方便从 SSH 追踪长时间的自举。

引入 AMD64 CRC32C 支持前的[宿主构建计时和 ELF 摘要](leaf-build-results.json)使用 rustc 1.103.0-nightly（9431e4e32）和固定的 LLGo 版本。每个架构对 21 个模块执行一对预热和四对交替顺序的串行构建。每轮逐一比对所有 ELF 及实际 rustc 调用次数。这 63 个 ELF 也分别与 [3bd6eca 的验收盘](three-isa.md)构建时保留的相应模块文件一致。

| 架构 | 单独编译次数 → 复用后 | 单独编译中位数 | 复用后中位数 | 配对耗时变化中位数 |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 21 → 2 | 14.122 s | 13.443 s | −7.42% |
| RV64 | 21 → 1 | 13.208 s | 12.675 s | −4.64% |
| AMD64 | 21 → 1 | 13.403 s | 12.260 s | −8.37% |

在加入 AMD64 路径后，沿用同一台机器、CPU、工具链和配对方法[重新构建 63 个模块](leaf-build-crc-results.json)。独立构建与共享构建逐一匹配。与上次的 63 个文件逐一比较，只有 AMD64 的 ext4 和 storage 发生变化。本轮运行时目标文件编译次数合计由 63 次降为 5 次。

| 架构 | 单独编译次数 → 复用后 | 单独编译中位数 | 复用后中位数 | 配对耗时变化中位数 |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 21 → 2 | 13.425 s | 12.543 s | −6.38% |
| RV64 | 21 → 1 | 13.100 s | 12.289 s | −6.20% |
| AMD64 | 21 → 2 | 13.481 s | 12.556 s | −6.51% |

配对变化逐组计算后取中位数。首轮 ARM64 有一对增加 0.28%。固定宿主 CPU 30，其他 CPU 同时执行来宾构建。样本只覆盖这些模块的热缓存构建，未计入系统库、内核、驱动、加载器、签装、引导或服务运行时间。复测时选择一个可用的宿主 CPU。

```sh
cargo build --frozen -p glenda-build --bin glenda
taskset -c 30 python3 -B tests/bench/leaf_build.py target/leaf-build.json
```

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

### 首核受控 Native Carrier

v5 在单模块 `go-receive` 签名清单通过后、第一次模块装载前运行[架构后端](../../kernel/arch/src/carrier.rs)。入口固定在已加载 CoreImage 的汇编标签。此时执行的是受控 Rust 代码，下一阶段才由叶加载器校验模块容器和切片并执行 LLGo。普通启动、常驻模块及四模块诊断都不安装这个临时分派器。

[启动预留](../../kernel/arch/src/carrier/host.rs) 在首主体实际 CSpace 中登记固定的 Thread、服务 CSpace、Notification 和两个 Frame，持有来源 RAM 和各项管理授权的租约。首主体经真实寄存器入口查询 0521，用 TX.Control 提交 040A 并调用 0522。检查错误 ADMIN、重叠栈、过期序号、未授权激活和重复许可。该路径只允许预先选定的启动 CPU、入口和内存范围，不向通用 Retype 提供新类型。

三次启动分别有独立的 principal、临时监督态根、两端不映射的 64 KiB 栈、数据页和 TX/RX。服务在实际入口核对 B0–B3、SP、StartInfo、硬件 TLS 和只读 RX.Control。ARM64 使用 TPIDR_EL0，RV64 使用 tp，AMD64 使用 IA32_FS_BASE。服务通过自己的空间查询 Thread，无法借用首主体的管理权限。检查管理端和服务端均拒绝 0520、0529、052B–052D。受信入口与核心同特权级，RX 的核心写别名仍在该根中，不能将它用于隔离不可信代码。

- `NATIVE_EXIT` 由运行中的线程经 0526 自行退出。
- `NATIVE_REVOKE` 在第二次 Thread 查询进入核心时封闭真实管理根，确认授权查找失败、仍有租约时排空返回 AGAIN，服务不再恢复。
- `NATIVE_EXPIRE` 在完成查询后只自旋。首核定时 IRQ 接管并撤权。[定时器](../../kernel/arch/src/preempt.rs) 取首主体原期限、线程剩余额度和绝对截止时刻中最早的一项。启动驱动一次授权最多 16 ms 执行时间和 250 ms 墙钟时间，首主体补充预算的等待不计入执行时间。中断延迟可能产生超支，后端保留实际经过的刻度。该检查不区分两项线程限制中哪一项先到。

三条路径均在原栈上拒绝迟到激活和提前排空。回到首主体栈后恢复硬件 TLS、旧根和原有定时期限，检查服务写入的 TLS 与 TX。完成核心排空后再验证重复排空失效、逐字清零临时 RAM 和表页、归还租约。证据只覆盖单核顺序执行和嵌套于首主体预算的一次性许可。v5 不覆盖通用 0412、0418、跨核运行、0523 保存恢复或外部 0526 票据。

### 两条登记线程之间的 LLGo 接续

v6 在上述三次启动后使用第一次正式装载的 `go-receive` 切片。[ReceiveJob](../../kernel/arch/src/leaf/receive.rs) 保留同一签名映像、固定容量堆、四个帧槽和一个执行器，只有当前运行的启动 CPU 可以借用这些对象。每次 040A 绑定都通过原叶加载器将已验签的程序段映射到对应临时根，并复核恢复地址落在 RX 段。模块的 `runtime.tlsPtr` 仍由诊断转发层实现，当前载体对象直接放在硬件 TLS 页偏移 64，影子根回调核对 TLS 寄存器及实际栈范围。两条线程各自从 CoreImage 入口进入模块，不切换到旧的叶测试栈。

1. M1 调用真实 LLGo Receive。在分配父帧时，影子根保留两个活对象，回收另两个成环对象。执行器接管两层帧并枚举内部指针根之后，M1 清除 TLS 暂存和模块全局指针，经 0526 退出。旧栈、窗口、TLS 页和临时页表均清零并归还。启动线程再次扫描挂起根，确认两个活对象仍在，输出 `NATIVE_PARK`。
2. M2 用新的 principal、SP 和硬件 TLS 重新注册模块全局指针，核对私有恢复入口和两层帧，先让另一个任务完成。原任务一次恢复后再次挂起，旧等待代次必须失效。随后 M2 用本地诊断 Channel 领取 31，通知原任务，拒绝重复通知并恢复得到 42。M2 以自己的登记主体完成一次回复和确认。只有帧池清空、堆排空、M2 退出并归还私有页后才接受 `NATIVE_RESUME`。

这里使用同一启动 CPU 的两个连续线程寿命，没有跨 CPU 并行。Channel 使用诊断专用能力空间，仅在 M2 内领取并结算。M1 退出时没有未了回复凭据。这条路径没有覆盖由 M1 领取、保留凭据并在 M2 执行业务后返回 M1 结算，也没有实现通用 M/P 调度。

### 原线程停止后恢复结算

v7 保留前述路径，并用另一对 040A 线程和独立的任务代次验证[受控停点](../../kernel/arch/src/carrier/handoff.rs)。仅在启动 CPU 上执行，两个绑定使用各自的临时表池。建立根时核对其他线程的栈、TLS 和 IPC 窗口所在虚拟地址均未映射。

1. M1 挂起 LLGo 的两层 Receive，在自己的 64 KiB 栈上建立诊断 Channel 并以实际登记主体领取请求。回复 ID 和 Channel 留在这张栈上。向另一线程传递的业务值只有标量 31。服务在显式函数调用处让出执行，汇编保存其 C ABI 被调用者保存寄存器、返回地址及 SP，切回首主体。现场只在这个调用边界有效。
2. 首主体经寄存器入口发出 0523，取得与该启动主体和 Thread 绑定的单项票据。检查过期 seq、重复停止、错误票据、未完成的 0501/0502、错误主体句柄和重复 Finish 均失败。确认旧栈和旧根非活动、核销本次许可后领取停止序号和 stopID。挂起根仍可枚举，记录 `NATIVE_STOP`。
3. M2 独立获准激活。它先运行另一任务，再恢复、挂起和重新唤醒原任务。返回 42 后 M2 自行退出并排空。首主体用新序号发出 0522，核发新许可，恢复 M1 的临时根、硬件 TLS 和原栈。M1 核对 Thread 对象、执行代次、CPU、登记主体、序号变化和 TLS 标记，再通过原 Channel 完成一次回复和确认。只有 M1 也退出并排空后才记录 `NATIVE_OWNER`。

v7 的 EXIT、REVOKE 和 EXPIRE 三个独立探针继续使用 16 ms 执行、250 ms 墙钟上限。初次扩大诊断工作量后，AMD64 曾在第一个 LLGo 线程触及时限，旧日志未区分哪一项先到。当前仅为实际映射签名 LLGo 代码的线程单独设置每次许可 64 ms 执行、2 s 墙钟上限。首主体固有额度和周期不变。超时诊断记录主体、已用刻度、执行上限和是否越过墙钟期限。正常完成时，`NATIVE_SLICE` 记录每次许可的主体、运行序号、执行与墙钟纳秒数。计量从授权生效至最后一次退出或停止扣账，执行用量从启动临时根后算起并扣除首主体等待补充预算的时间。离线复验按顺序检查五段记录，核对 `boots.<arch>.native_slices` 及时间上限。

这项测试不覆盖异步打断任意指令后的寄存器保存恢复、跨核迁移、通用票据调度或并发服务。Channel 仍是诊断专用能力空间内的核心对象，尚未通过通用服务端 0601 入口交付。定时 IRQ 触发的超时撤权仍然直接终止执行，不能从该位置恢复。

### 两个受信实例的同核普通分派

v8 在第一次装载中增加 G9 的一条单核路径。[装载器](../../kernel/arch/src/leaf.rs) 在已有 `go-receive` 签名域中，对同一容器独立校验并装入两份实例。每份的程序段必须放入原 2 MiB 暂存区的各自 1 MiB 区间。A 和 B 各有真实 040A 主体、CSpace、临时根、许可、硬件 TLS、受保护栈、模块全局数据、堆及帧池。启动适配器只把当前实例的段映射到对应的服务地址。两者仍以内核特权执行，仅适用于通过审查的诊断模块。

[核心分派记录](../../kernel/core/src/carrier/dispatch.rs) 只在一对首次就绪的服务之间建立单个专用端点。启动时原子保留该对象，第二次构造返回 BUSY。首主体校验两个管理空间句柄，在没有对外发布的 Channel 上执行 0608 的 `bind_receiver`，取得目标 CSpace 实例与绑定代次，随后关闭唯一管理句柄。该 Channel 只用于绑定，不留可用的队列入口或别名。两端的同值本地句柄分别只具查询及 SEND 或 RECV。受保护的接纳记录持有来源租约、主体、分区、标签、线程对象、执行代次、窗口代次和内部序号。没有新增原生方法、模块导入或传输格式。

[启动分派器](../../kernel/arch/src/carrier/direct.rs) 使用固定的本地 Receive 协议、单一方法和 8 字节标量，限同分区、零截止的立即尝试。接纳在核心锁内完成，LLGo 在释放锁后运行。每次进入都复核实际活动线程、页表根、TLS、窗口代次和许可余量。

1. B 在自己的线程中发布接收名额。撤回一次后旧等待代次失效，B 发布新名额并在受控停点交还执行权。
2. A 的 LLGo Receive 已挂起并登记两层帧。A 先验证错误实例和过期请求被拒绝，再用 SEND 提交 31。核心复查停止中的 B 及 RECV，固定两端租约并一次提交。再次发送、A 越权回复和提交后的撤回均被拒绝。A 保存现场。
3. B 经新许可恢复，在自己的线程上核对协议、调用来源、标签和内部请求身份，领取一次输入，执行 LLGo 得到 42 并回复一次。B 退出并排空后，A 再获准运行，按等待代次领取回复一次并唤醒原任务，恢复后得到 53。重复领取、重复回复和重复通知均失败。两端退出且分派记录无剩余租约才记录 `NATIVE_DISPATCH`。

v8 这一轮不使用 SQ/CQ、Short 或 Endpoint.Call 的请求位置。启动驱动显式选择 B、A、B、A，四次执行均经常规诊断许可，没有使用 §20.3 的同步线程交接优化。未覆盖共享端点的混合排序、多核并行、跨分区导入、生产会话绑定、任意方法、接纳后取消、失败接管或运行时重装。原生调用的独立验证不能代替本项。

### 已接纳的取消与早到结果

Receive v9 在同一绑定上依次执行三轮，每轮由 B、A、B、A 各自获准。两线程均经过序号 5、9、13、17、21、25，每次停驻票据绑定运行序号。每轮结束核对没有剩余租约、待交付数据或帧根，才能发布下一份名额。接收名额和发送等待各自使用递增代次。每个已接纳请求另有单调内部序号。v9 上限为三，v16 将上限增至四。重试、撤回或旧通知不会重用该序号。所有 LLGo 入口和 0523 停点均在释放核心锁后执行。

| A 的等待代次 | 实际路径 |
| --- | --- |
| 2 | 两个真实帧已挂起。A 提交 31，B 回复 42。A 的通知返回一次入队请求，原任务恢复后返回 53。 |
| 4 | 两个帧已挂起。A 在接纳后、B 领取前请求取消，保留 SEND 租约。B 不能领取或回复，原 B 确认未执行并释放 RECV。原 A 只可领取一次取消终局。确认后按任务和等待代次核对并清空两个已挂起的帧，不再进入该任务。 |
| 6 | 复用上轮的原址帧对。[执行器](../../runtime/go/src/lifecycle/receive.rs) 在签名入口返回且帧内容核验后、逻辑挂起前提交 37。B 执行实际 LLGo 并回复 48。原 A 在 Preparing 状态收到结果，通知不请求入队。挂起检查直接转为 Ready。旧取消和迟到信号均无效，唯一一次恢复返回 59。 |

这里的早到相对于 G 的逻辑挂起。等待 B 完成时，A 的原生载体已在受控点停止。该诊断没有调度其他 G 来模拟通知，也没有跨 CPU 并发。取消仅覆盖原接收者尚未领取的无副作用标量方法。B 已经领取时该接口拒绝取消，不覆盖已执行的业务回滚、通用 defer、服务异常接管或自动重试。取消清理不操作正在运行的 Go 栈。宿主测试另核对撤权时两份租约的独立保活、错代结算、无效帧不得提交和额外轮次拒绝。

### 领取后放弃等待与迟到回复（v16）

v16 在 v9 的三轮之后复用同一 0608 绑定，接纳上限从三笔增至四笔。第四轮由 [普通分派驱动](../../kernel/arch/src/carrier/direct.rs) 依次运行 B、A、B、A、B、A。两线程各用序号 29、33、37 三份许可。B 领取后仍须完成这笔请求，A 只放弃自己的 Go 等待。

1. B 发布接收名额，A 挂起两帧并提交标量 43。B 领取后清空分派槽中的输入，释放调度锁，把标量留在原栈并停驻。
2. A 使用等待代次 8 将[分派状态](../../kernel/core/src/carrier/dispatch.rs)从 Taken 转为 Abandoning。两份租约仍有效，B 保留一次回复权。[发送端执行器](../../kernel/arch/src/leaf/receive.rs)退役挂起帧，确认根数为零、旧任务失效且从未恢复。B 回复前，A 已复用任务槽并准备代次 10 的新等待。
3. B 继续执行并回复一次，释放 RECV。核心丢弃返回值，仅发布 Abandoned 清理状态。原 A 运行时以代次 8 领取一次并释放 SEND。普通领取、取消领取、错代和重复领取均失败。旧等待不能向新槽写入结果。四轮合计领取输入三次、回复三次、结清四次，包含一次领取前取消和一次领取后放弃，最终无残留租约。

本次只测单核、固定标量方法和两个仍然存活的受信主体。没有中止 B 的执行，也未验证外部服务、业务副作用回滚、跨核并发、原主体退出后的接管、故障重放或重装。

#### v16 优化版启动实测

[逐次记录](dispatch-v16.json)列出 2026 年 12 月 26 日的源码、工具、磁盘、ESP 分区、索引、内核和串口 SHA-256。三张镜像共用内核 FatELF `8d04dea766b7714b6343c51ecd7844455bb586b4fd6bd82cbd93e8475b1b8991`。三个 ESP 各通过一次 `fsck.fat -n`。宿主 CPU 37 上串行运行 TCG，每台来宾 1 vCPU、2 GiB，不挂根卷。ARM64、RV64、AMD64 的 Receive、四模块和普通 UEFI **首轮 9/9 通过**，没有重试。两个诊断报告均通过独立 `--review`。普通对照通过用户态 IPC 和诊断标记隔离检查。

每份 Receive 串口含 38 次许可计量，其中同核分派 18 次。新增六次许可中依次检查 `NATIVE_ABANDON` 和 `NATIVE_DISCARD`，都要求 `resume=0`。沿用原生探针与有限等待的 16 ms 执行、250 ms 墙钟上限。分派每份许可仍限 64 ms，同一线程沿用首次许可起算的 2 s 截止时间。一次通过不能证明持续负载下的时限保证。

### 两个接收分支、定时器和取消（v17）

[受控入口](../../kernel/arch/src/leaf/receive/select.rs)在 A 丢弃迟到回复后继续使用同一份许可。每轮先让签名 LLGo Receive 挂起两帧，再由 [Rust 执行器](../../runtime/go/src/lifecycle/select.rs)接管该等待。[固定容量队列](../../runtime/go/src/lifecycle/select/channel.rs)按索引 0、1、2、3 分别登记两个标量接收分支、定时器和取消。每次只允许一个分支胜出，结果只能领取一次。

| 等待代次 | 胜出事件 | 结果 |
| --- | --- | --- |
| 12 | 通道 1 收到发送 | 交付 31，恢复后返回 42。 |
| 14 | 定时器到期 | 以当前硬件刻度触发，退役挂起帧，未恢复。 |
| 16 | 取消 | 退役挂起帧，未恢复。 |
| 18 | 通道 1 关闭前已缓存 37 | 关闭后拒绝新发送，先交付缓存值，恢复后返回 48。 |
| 20 | 通道 1 已关闭且缓存为空 | 交付零值，恢复后返回 11。 |

五轮共登记 20 个分支、唤醒 5 次、恢复 3 次、退役 2 次，最终根数为零。逐轮检查旧取消票据、重复触发、重复取结果及绕过选择直接唤醒均被拒绝。最后关闭从未胜出的通道 0，确认没有残留等待。定时器使用已到期的受控触发，未测真实睡眠延迟。此次只验证单核执行器独占的标量队列和已签名 Receive 续行，未接入 LLGo 自动生成的 `select` ABI，未验证 SMP 并行、阻塞发送、通用 Go 指针载荷或多分支公平性。

#### v17 优化版启动实测

[逐次记录](select-v17.json)列出 2026 年 12 月 26 日的九份串口、源码、工具、磁盘、ESP 分区、索引和内核 SHA-256。ARM64、RV64、AMD64 分别启动 Receive、四模块和普通 UEFI，**首轮 9/9 通过**。三个 ESP 各通过一次 `fsck.fat -n`，内核 FatELF 逐字节相同，摘要为 `565c9b928c2170f2f04000fa4cdc0f0c02a4f11cd04ca4df1b6a6190a952b5d8`。所有启动均在宿主 CPU 37 上串行运行，使用 TCG、单 vCPU、2 GiB，不挂根卷。普通对照通过用户态 IPC 检查，四模块与普通日志均无选择事件。两份诊断报告通过独立离线复核。

每架构仍有 38 份 Receive 许可计量。五条 `NATIVE_SELECT` 和一条 `NATIVE_SELECTED` 依次出现在 `NATIVE_DISCARD` 之后、`NATIVE_SLICE principal=16391 seq=37` 之前。沿用 v16 的执行预算与墙钟截止，未增加许可。30 项宿主验证器测试通过，覆盖遗漏、重复、乱序、错误胜者或结果、清理计数错误和四模块混入选择记录。单次通过不保证持续负载下的时限。

### 反复挂起与十六项并存的等待（v20）

[负载测试](../../kernel/arch/src/leaf/receive/load.rs) 使用真实的签名 Receive 入口。首两代各预热一次，再测 1,000 个样本。每个 repark 样本把一个任务挂起，经过八次无结果唤醒，每次更换等待标识，最后提交一个结果并退出。每个 wave 样本依次挂起 16 个任务，枚举 16 个根，再按相反顺序完成并回收。两种负载均检查帧归还和执行器排空。任务状态增量为 104 字节，一对帧共 64 字节，保留任务和等待标识的槽为 64 字节。各项只计算 LP64 结构布局，排除共享通道、分配器、堆和执行栈。根槽指向同一参数，不能据此推算不同堆对象的扫描代价。

[首轮九次引导与原始计时摘要](load-v20.json)来自同一份 release 内核 FatELF，分别配 Receive、四模块调用链和普通树内模块。三张 ESP 均经只读文件系统检查。Receive 模块与 v19 逐字节相同。每架构两代共实测 16,000 次重新挂起、32,000 个按批完成的任务。下表分别列出第一代和第二代读数，吞吐按总完成次数乘计时频率再除以总 tick 计算。wave 的延迟是整批 16 个任务的用时。

| 架构 | repark p50，微秒 | repark 完成数/秒 | wave p50，微秒 | wave 完成数/秒 |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 43.38 / 43.41 | 2,154 / 2,032 | 165.10 / 165.47 | 8,604 / 8,426 |
| RV64 | 45.80 / 46.00 | 2,105 / 1,859 | 174.80 / 174.70 | 7,899 / 8,094 |
| AMD64 | 26.93 / 27.07 | 3,046 / 3,224 | 108.16 / 107.99 | 12,812 / 12,503 |

首轮表中各组 p99 为 9.13–9.32 毫秒，直接用 p50 的倒数会大幅高估吞吐。实测为单 vCPU、2 GiB、TCG、非独占宿主，同期有自举编译。Receive 与调用链用宿主逻辑 CPU 37，普通引导用 39。每个执行器只有一个所有者，16 个等待共享一个串行载体。测试没有覆盖跨核调度与生产服务的请求速率。34 项宿主测试通过。v19 的三份历史记录用原构建和显式版本开关复核通过，默认 v20 验证器拒绝这三份缺少负载结果的旧记录。

#### Receive 三轮复核

[逐轮记录](load-v20.json)的 `boots` 保留首轮九次引导，`receive_rounds` 仅记录 Receive。首轮通过 `boots_ref` 引用原读数，后两轮分别保留串口 SHA-256 和实测结果。重试数据未并入上表。四模块调用链与普通引导只计首轮。

| 轮次 | ARM64 | RV64 | AMD64 | 整轮 |
| --- | --- | --- | --- | --- |
| 第一次 | 通过 | 通过 | 通过 | 通过 |
| 第二次 | 通过 | 墙钟超时 | 未运行 | 失败 |
| 第三次 | 通过 | 通过 | 通过 | 通过 |

第二轮 ARM64 的 38 次许可和 10 组计时通过 [v20 串口检查](../../tests/boot/go_runtime.py)。RV64 已报告相同的签名目录索引，随后出现 `CARRIER_TIMEOUT principal=16384 used=5524 limit=160000 wall=true` 和 `FAIL native time limit`。执行量 5,524 ticks 低于 160,000 ticks 的执行上限，墙钟期限已到。原生探针仍限 16 ms 执行和 250 ms 墙钟。该次未产生完整许可计量或负载读数，验证器按故障拒绝。顺序执行到此停止，未生成本轮 `diagnostic.json`。

第三轮从 ARM64 起完整重试。以首轮的切片记录和清单中的 release 镜像、索引、模块摘要为基准，用 v20 的 `review` 离线复核第一轮和第三轮。两轮各架构均通过事件顺序、串口摘要、38 次许可和 10 组计时比对。报告中的 `esp_sha256` 由验证器对整个 `glenda.img` 计算，对应清单的 `images.go_runtime.disk`。第三轮通过仍不能确定第二轮超时的原因或排除复发。

### 跨载体的任务句柄与时钟边界（v21）

[逐次记录](load-v21.json)固定基线 acde82b、16 份覆盖文件、908 份常规文件的整树摘要、三张 ESP 和九次引导。ARM64、RV64、AMD64 均以单 vCPU、2 GiB、TCG 运行，宿主同时进行系统自举。每个架构的 Receive 路径都实际完成 38 个原生时间片、16 次退出与十组计时。四模块调用链和普通启动均单独核验。旧版证据用 `--legacy-v20 --review` 显式回放。发布态 Linux 的四架构集合与拥有三个汇编桥的独立 Go 诊断集合分别校验。

引导期 [KHandle 验证](../../kernel/arch/src/leaf/receive/khandle.rs)使用两个任务各自的句柄空间。端点权能在 M1、M2 和 M1 间随任务转移，每次复制仅授予所需权限。覆盖在等待期间保留租约、缓存淘汰、关闭、同槽复用、旧代及外部空间拒绝和最终清空。每次仅允许一个完整的 `GLENDA:NATIVE_KHANDLE` 记录。这条路径仍限于引导诊断中的标量端点，尚未验证并发 GC、完整对象类别和通用终结器。

| 架构 | 同时等待 16 项，每秒完成数，两代 | p50（微秒） | p99（毫秒） |
| --- | --- | --- | --- |
| ARM64 | 8375 / 8258 | 169.18 / 168.19 | 9.30 / 9.32 |
| RV64 | 7312 / 7439 | 195.00 / 196.20 | 9.35 / 9.32 |
| AMD64 | 12146 / 12900 | 109.65 / 108.75 | 9.34 / 9.26 |

早期复跑出现过 ARM64 时间片超额。现在先结算旧时间窗，再发布新的墙钟截止时间。AMD64 同时处理屏蔽本地 APIC 定时器与过期中断到达的竞争，只有确认到期且没有等待处理的中断才使用过期路径。诊断验证器拒绝 `CARRIER_CLOCK` 和 `CARRIER_WINDOW` 错误标记。保留原先的时间上限，单次九次引导全过仍不能排除宿主抢占下的偶发长尾。

#### 复建 v16 至 v21

在具备离线依赖、LLGo 工具和三架构固件的仓库根目录执行。默认以 `git archive acde82b` 为基线，从引入 [v21 清单](load-v21.json) 的提交恢复清单中十六个文件。清单尚未提交时使用工作区中通过摘要核对的文件。复建历史版本时将 `version` 改为 20、19、18、17 或 16，保留相应的历史基线与覆盖文件。CPU 编号沿用实测宿主配置。v19 初始编译使用 35–37，随后收紧至 35–36。下方的普通引导统一使用 37，可按宿主条件调整。

v18 至 v21 构建期间使用仓库已有的开发签名目录，下面的命令在构建结束后移除临时链接。v16 和 v17 在隔离目录单独生成开发密钥。更换密钥后，核对新构建与自身报告的一致性，磁盘和内核摘要可能变化。

```bash
set -eo pipefail
umask 077
repo=$PWD
version=21
work=$(mktemp -d "$repo/target/v$version.XXXXXXXX")
build_cpus=34-37
export CARGO_BUILD_JOBS=3
case "$version" in
    16)
        manifest=docs/implementation/dispatch-v16.json
        base=7ec2006
        overlay=d86c4c2
        export GOMEMLIMIT=760MiB
        ;;
    17)
        manifest=docs/implementation/select-v17.json
        base=a3c796a
        overlay=$(git log -1 --diff-filter=A --format=%H -- "$manifest")
        export GOMEMLIMIT=720MiB
        ;;
    18)
        manifest=docs/implementation/mark-v18.json
        base=2280a1c
        overlay=$(git log -1 --diff-filter=A --format=%H -- "$manifest")
        export GOMEMLIMIT=720MiB CARGO_BUILD_JOBS=2
        build_cpus=35-37
        ;;
    21)
        manifest=docs/implementation/load-v21.json
        base=acde82b
        overlay=$(git log -1 --diff-filter=A --format=%H -- "$manifest")
        export GOMEMLIMIT=500MiB CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
        build_cpus=34-36
        ;;
    20)
        manifest=docs/implementation/load-v20.json
        base=ad0dc1b
        overlay=$(git log -1 --diff-filter=A --format=%H -- "$manifest")
        export GOMEMLIMIT=500MiB CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
        build_cpus=34-36
        ;;
    19)
        manifest=docs/implementation/pins-v19.json
        base=da78bc1
        overlay=$(git log -1 --diff-filter=A --format=%H -- "$manifest")
        export GOMEMLIMIT=720MiB CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
        build_cpus=35-36
        ;;
    *) exit 2 ;;
esac
git archive "$base" | tar -xf - -C "$work"
python3 - "$manifest" "$work" "$overlay" <<'PY'
import hashlib, json, pathlib, subprocess, sys
data = json.loads(pathlib.Path(sys.argv[1]).read_text())
for name, expected in data["sources"].items():
    content = (subprocess.check_output(["git", "show", f"{sys.argv[3]}:{name}"])
               if sys.argv[3] else pathlib.Path(name).read_bytes())
    assert hashlib.sha256(content).hexdigest() == expected
    dest = pathlib.Path(sys.argv[2]) / name
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes(content)
if data["version"] >= 18:
    work = pathlib.Path(sys.argv[2])
    paths = sorted(p.relative_to(work).as_posix() for p in work.rglob("*") if p.is_file() and not p.is_symlink())
    assert len(paths) == data["tree_files"] and len(data["sources"]) == {18: 7, 19: 7, 20: 5, 21: 16}[data["version"]]
    rows = "".join(f"{hashlib.sha256((work / p).read_bytes()).hexdigest()}  {p}\n" for p in paths)
    assert hashlib.sha256(rows.encode()).hexdigest() == data["tree_manifest_sha256"]
PY
export GLENDA_X86_HOST="$repo/target/x86-host/usr"
export GLENDA_LLGO_REV=36993b18d86e4b77221249972831fdeec2773038
export GLENDA_BUILD_JOBS=2 GOMAXPROCS=2 GOFLAGS=-p=1
cd "$work"
mkdir -p target/host tmp go-cache
cp -a "$repo"/target/host/{tools,llgo} target/host/
export TMPDIR="$work/tmp" GOCACHE="$work/go-cache" CARGO_TARGET_DIR="$work/target/cargo" RUSTC_WRAPPER=
if (( version >= 18 )); then
    test -f "$repo/target/host/keys/module.seed"
    ln -s "$repo/target/host/keys" target/host/keys
    trap 'unlink target/host/keys' EXIT
fi
taskset -c "$build_cpus" cargo xtask --offline go-diagnostic --release
taskset -c "$build_cpus" cargo xtask --offline go-chain-diagnostic --release
taskset -c "$build_cpus" cargo xtask --offline media riscv64-uefi-release aarch64-uefi-release x86_64-uefi-release
if (( version >= 18 )); then
    unlink target/host/keys
    trap - EXIT
    taskset -c 37 python3 -B -m unittest discover -s tests/boot -p 'test_go*.py'
fi
if (( version >= 19 )); then
    taskset -c 37 env PYTHONPATH=tests/boot python3 -B - <<'PY_CHECK'
import json, pathlib, subprocess
import go_chain, go_runtime, media
ordinary = media.inspect(release=True)[0]
kernel = media.read(ordinary, "Glenda/kernel.fatelf")
for disk in [ordinary, *(m.inspect(media.TARGET, release=True)[0] for m in (go_runtime, go_chain))]:
    assert media.read(disk, "Glenda/kernel.fatelf") == kernel
    part, = json.loads(subprocess.check_output(["sfdisk", "-J", disk]))["partitiontable"]["partitions"]
    assert part["start"] == 2048 and part["type"].upper() == "C12A7328-F81F-11D2-BA4B-00A0C93EC93B"
    with disk.open("rb") as f:
        f.seek(part["start"] * 512)
        esp = f.read(part["size"] * 512)
    assert len(esp) == part["size"] * 512
    path = pathlib.Path("tmp/check.esp")
    path.write_bytes(esp)
    subprocess.run(["fsck.fat", "-n", path], check=True)
    print(disk, go_runtime.digest(esp))
    path.unlink()
PY_CHECK
fi
for test in go_runtime go_chain; do
    taskset -c 37 python3 -B "tests/boot/$test.py" --release --output "$test"
    taskset -c 37 python3 -B "tests/boot/$test.py" --release --review "$test"
done
taskset -c 37 env PYTHONPATH=tests/boot python3 -B - <<'PY'
from pathlib import Path
import re, subprocess, tempfile
from media import inspect, firmware, check_rootless
disk, _, arches = inspect(release=True)
for arch in arches:
    log = Path(f"ordinary-{arch}.log")
    with tempfile.TemporaryDirectory() as tmp, log.open("xb") as stream:
        subprocess.run(firmware(arch, disk, Path(tmp), 1), stdin=subprocess.DEVNULL,
                       stdout=stream, stderr=subprocess.STDOUT, timeout=90, check=True)
    check_rootless(arch, 1, log)
    assert not re.search(rb"GLENDA:(WATCH|NOTIFY|PROGRESS|CHAIN|NATIVE_|GO_MARK|GO_PINS)", log.read_bytes())
PY
```

### 暂停期间由 Go 选择扫描线程和页

Receive v10 将 [Go 策略](../../tools/llgo/testdata/rescue/policy.go) 编入签名诊断 ELF。独立的 040A 线程 16393 使用自己的保护栈和 TLS，模块仅映射一页 RX。常驻候选和结果各有一个固定槽，进入 Go 前先取出三个标量并释放锁。策略无循环、辅助调用、TLS 访问、堆分配或间接跳转。[准入检查](../../tools/llgo/check_rescue.py) 固定审核过的 LLGo 函数体和三种机器码页，检查链接入口、零字节栈帧和重定位，内核再次验证装载后的整页摘要。工具链改变需重新审查。构建时在真实产物副本上变异 IR、机器号、指令、栈记录和重定位并检查拒绝。

[诊断驱动](../../kernel/arch/src/carrier/rescue.rs) 按轮发布代次、首核编号、工作类别、最低额度和计时器游标。Go 在至多两项中筛掉旧代、错核、错类、零句柄或不足额的候选，优先最小足额项，同额取句柄与游标异或后较小者。交换输入必须得到同一选择，双候选时反转游标必须选中另一项。内核核对授权、代次与候选归属，只有被选工作线程才能消费一次真实许可。宿主按日志独立重算选择并核对后续执行顺序。

1. Go 先选 M1 和唯一普通缓存页。M1 退出留下两层 LLGo 帧和一条根。进入暂停时核对没有待消费普通许可、没有旧就绪项且普通页已用。
2. 暂停后才新建 M2 和两个扫描线程。所有新线程都先实际尝试未授权许可并得到拒绝。两轮扫描复核冻结根和存活堆对象。页 2、3 来自启动 RAM 授权范围内与载体区间分离的预留，按选择写入和读回动态值。
3. 仅剩普通 M2 且预留页耗尽时，两项均返回零。再次检查根后解除暂停，Go 选择 M2 恢复业务并返回 42。三页均逐字验证清零后释放授权。

在 `9628aa5` 加本次改动的三架构记录中，ARM64、AMD64 依次选 16395/页 3、16394/页 2，RV64 顺序相反。每次重跑按新游标验算，顺序可变。三架构策略及扫描线程单次许可记录的最大运行时间为 1,969,509 ns，最大墙钟时间为 20,113,784 ns。普通 UEFI、Receive 和四模块诊断的内核 FatELF SHA-256 均为 `c4dc352dc59a268fb16fd9039fb989b84eb33bc5e6f2b082f247888bce21626f`。Receive ESP SHA-256 为 `d5902a14a305e2231ab01d356375825e756d51df2b11d3ef0622e1f8e7c3af46`。

同期四模块对照首轮在 RV64 出现 `CARRIER_TIMEOUT principal=16384 used=179012 limit=640000 wall=true`，该轮失败。改用较空闲的宿主核后，同一镜像和预算下三架构完整重跑通过。记录保留首轮超时，不能从一次通过推断高负载稳定性。

这里暂停的是单核 Receive 业务。普通许可与单页缓存耗尽仅覆盖本诊断域。v10 调度线程沿用首主体预算和原有时限。策略参数固定，代次指发布轮次。这里没有验证普通 Go 参数热更新、CPU 热插拔、全系统暂停、跨核竞争、通用分配器或生产调度服务。

### 受限策略线程的独立保留

v11 在签名 Receive 诊断里使用原生 Invoke 调用 0418。首主体以 ADMIN 和线程 RUN 为已登记、在首核就绪的 16393 预留每 10 ms 的 2 ms，首主体仍为每 10 ms 的 1 ms。[核心记录](../../kernel/core/src/carrier/reserve.rs) 绑定线程根、代次、核和就绪序号。0410 的预算引用使用 BootInfo 实际安装的本核 SCHED 句柄。引用必须与该份预留同额同周期，不重复留扣。负测覆盖错误管理句柄、错误 CPU、重复创建、错误 SCHED、参数不符、重复绑定、普通许可冲突、持有期间解除或释放及重复结算。策略线程退出并排空后才移除引用并释放该槽，旧标识失效。

[计时切换](../../kernel/arch/src/preempt.rs) 在本核屏蔽中断时等待首主体本期真正耗尽，以实际过期时间扣除迟到债务，再将定时器交给保底线程。首主体在此期间不运行。策略线程每次打开额度时同时受原有 64 ms 执行上限、首次许可的 2 s 墙钟截止时间和保留周期限制。整数 tick 不足的额度向下取整。中断或提前退出均按实际运行 tick 结算，跨期未用额度丢弃，中断迟到造成的超支抵扣后续额度。遇到本期耗尽时，复核再次领取返回 AGAIN，保留原栈等待下一期。恢复首主体时保留原周期相位、过期债务和当前周期边界。错过的整期不累加。该诊断用单核等待来验证预算归属，不提供通用调度器。

第 9 号运行序列位于两帧挂起且普通许可与缓存均耗尽之后。[保底线程](../../kernel/arch/src/carrier/entry.rs) 等待本地定时中断和额度拒绝，再进入 Go 执行新事实选择。宿主复核首主体到期与恢复时间、各许可间隔互斥、补充边界的统一相位、最后一次拒绝和恢复顺序及实际扣费 tick 到运行纳秒的换算。

| 第 9 号序列 | IRQ | 本期拒绝次数 | 累计运行 ns | 墙钟 ns |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 1 | 1 | 2,285,520 | 9,500,576 |
| RV64 | 1 | 1 | 2,408,000 | 10,970,400 |
| AMD64 | 2 | 2 | 4,366,142 | 20,328,889 |

累计值可跨多个保留周期。AMD64 第 5 号序列有明显 TCG 中断延迟，累计运行 27,064,740 ns，墙钟 130,397,950 ns，记录 3 次 IRQ 和 11 次本期拒绝。该结果仅证明周期计费和债务处理，无法证明硬实时中断上界。探索镜像曾在 AMD64 普通分派线程 16392 超过 64 ms，最终镜像首轮在 RV64 普通线程 16387 达到 640531/640000 ticks，均计失败。错开宿主编译后，最终镜像未放宽时限，在三架构重跑通过。Receive ESP SHA-256 为 `e2c9c3465202e36eb629d8eef650ca24cb12b080fc082b915cafcb771480377b`，普通 UEFI、Receive 和四模块诊断的内核 FatELF SHA-256 均为 `e1b68621624c04644afc0c50ea76c0715b74249245b57f77c65dcaaa7aff2fa0`。

同核四模块对照在三架构完成调用链、拒环、竞争与卸载。普通 UEFI 在三架构各使用单核和 2 GiB 内存、无根数据盘启动，均无保留线程记录，完成用户态 IPC 和 PASS。

v11 只有独立的策略线程使用这一保留槽。扫描线程与普通工作仍在首主体额度内。仅接入 0410 的内部预算引用及解绑、释放检查，没有发布调度窗口、决定和事件环或通用 0415/0419 票据接口。未覆盖普通环满、任意线程注册、多核调度或生产保底。

### 0419 撤销保留与排空

v12 继续使用首核的单个策略保留槽。首主体经原生 Invoke(ADMIN, 0419) 发起撤销。[核心准入](../../kernel/core/src/carrier/reserve.rs) 核对管理身份、权利和保留 ID。仍被引用、尚未结算或缺少可用后继路径时返回 BUSY。初次绑定前尚无后继，解除暂停后已有后继但仍绑定，两次均实测拒绝。此处交接条件限于诊断程序，要求首主体预算已恢复、最后一轮 Go 已选定 M2，且同核的实际 M2 处于就绪、未获许可状态。扫描工作和页选择在此之前已经完成，未实现一般服务依赖图。

[撤销过程](../../kernel/arch/src/carrier/entry.rs) 使用 [CSpace 的 Ticket 池](../../kernel/core/src/cspace.rs)。每份票据只有一种排空责任。撤权和改权继续核查派生树与在途租约，保留票据必须等受保护的所有者确认原载体离栈、结算和资源归还。先预留票据才封闭新的绑定和领取，任何查询都不能代替这次确认。

1. 从本核 SCHED 授权派生仅含 REV 的子句柄，逐个撤销并查询到终局，暂不消费。256 个槽全部用尽时 0419 返回 NO_RESOURCE。逐个 Finish 并验证重复消费失败，随后重试必须取得紧邻的下一张票据。
2. 受理返回 PENDING。拒绝重复撤销和新领取，拒绝其他线程句柄代查。原有 0501 零期限查询及提前 0502 返回 AGAIN，已过期的有限期限查询返回 TIMEOUT，票据保留。该 0419 场景只验证已到期查询。
3. 对仍被固定的线程根发起真实撤权，要求第二张票据独立待决。归还授权并消费撤权结果后，再查保留票据仍为 AGAIN。按 CSpace 实例、主体、票据和保留 ID 确认排空，连续两次 0501 返回阶段 1，0502 仅第一次成功，旧票据和旧保留 ID 均返回 STALE。

复验要求满池时最后一个序号、0419 和撤权序号连续，结束记录必须引用同一张 0419 票据。验收范围维持原 2 ms/10 ms 保留与原始运行、墙钟上限。这里没有提供通用 0410 窗口、0415 异步解绑或生产调度服务。

| v12 实测 | 满池最后一张 | 0419 | 线程根撤权 |
| --- | ---: | ---: | ---: |
| ARM64 | 622 | 623 | 624 |
| RV64 | 620 | 621 | 622 |
| AMD64 | 627 | 628 | 629 |

这些序号取自本次实测，复验按每次日志的实际值检查关系。Receive ESP SHA-256 为 `a5ca58458997f4074411d82e54464fad5b1e1a94b7496349aaeaf01f3f3e15a2`。普通 UEFI、Receive 和四模块对照的内核 FatELF SHA-256 同为 `e6603d6b6eb84ffe07442d6d1bd703e4c4cf20d29a61456c770b1e78cacf3697`。

四模块首次对照中，RV64 在 `CHAIN_RETRY` 之后恢复时超过墙钟期限，触发 `handoff.rs` 的截止时间检查。保留了这次失败记录。使用同一套镜像、原预算和原时限串行重跑后，三架构都通过了四模块对照。未证明原超时不再发生。

### 0501 有限等待与唤醒

v13 在签名 Receive 诊断的首核上增加两个受控 040A 原生线程。通过寄存器 Invoke 调用 0007，撤去 Thread.self 上已固定的 SIGNAL 权利，保留 QUERY 和 WAIT。每个线程用自己的 CSpace 产生一张待决票据。两个空间允许票据数值相同。这里验证原生载体上的本地票据，未接到 0419 的首主体等待、0503 通知、Go 协程或通用调度器。

[核心等待逻辑](../../kernel/core/src/carrier/wait.rs) 在同一临界区内核对运行代次、主体、线程、空间和票据，先查完成状态，再判绝对期限。恰在截止时已完成则成功，未完成则 TIMEOUT，零期限未完成则 AGAIN。只有未完成的未来期限进入 4→5。释放空间借用和锁后才切栈，旧现场退出并结清许可后才能发布 5→2。发布失败保留原判定供重试，重试时仍要查原票据。若已被消费，拒绝重新发布。经 2→3→4 重获许可，在原栈复核 TLS、主体、空间实例及票据代次，结果只交付一次。

[诊断驱动](../../kernel/arch/src/carrier/wait.rs) 每线程只允许一项等待，按同核顺序控制竞争，不覆盖跨核并行或任意抢占。每次执行仍限 16 ms，同一线程多次许可共用首次的 250 ms 墙钟截止。离栈期间不再累计该线程执行量。首主体交还空闲区间时保留原计费日历，不能为等待补发许可。

1. 主体 16396 先验证零期、过期和提前 0502。随后等待 40 ms，在启动栈上以向上取整的绝对计时器和 WFI 或 HLT 等待。定时器返回后唤回原栈，要求 TIMEOUT 且票据仍待决。若在切栈时已过期，无需空闲就应交付 TIMEOUT。许可尚有效时，继续完成剩余请求及排空，但该轮缺少定时器等待，诊断必须失败。
2. 对同一票据再次等待 100 ms。在离栈后释放固定授权，期限前完成。唤回后用过去的截止时间重查成功，0502 消费一次，旧票据失效。
3. 主体 16397 在 40 ms 等待中被撤权。归还授权后，迟到的唤醒必须返回 STALE，旧现场不能恢复。检查线程排空、旧代失效、地址空间和栈资源释放。三轮均拒绝普通 Ready 插队与旧代回调。

`PROGRESS_WAIT` 的 armed、until、wake 单位为纳秒。idle、fired、cutoff 和 ticks 是按 hz 计的时钟刻度，分别表示进入空闲、定时器返回、墙钟截止和执行计费。wake 是调度器再次查询时的采样，不能解释为中断到达时间。每线程至多暂存两条等待记录，退出执行或撤权后再打印，避免同步串口输出耗尽下次许可前的墙钟余量。复验将执行计费与前一条许可记录核对。

探索至定稿前共实际引导 33 次。下表按单次来宾启动计数。脚本遇错即停，未启动的架构不计，未把不同轮次拼接成一套通过证据。

| 定稿前镜像 | Receive 通过 / 启动 | 四模块通过 / 启动 | 普通通过 / 启动 |
| --- | --- | --- | --- |
| 早期单机探测 | 2 / 4 | — | — |
| v36 | 3 / 6 | — | — |
| v37 | 0 / 3 | 3 / 3 | 3 / 3 |
| v38 | 2 / 5 | 3 / 6 | 3 / 3 |

早期实现曾在输出日志和交接定时器时错过 40 ms 窗口，并在过期时直接报错。修正为先处理超时再单独核验空闲证据。另有 RV64 唤醒时已超过 250 ms、原 M2 或撤权执行超限、四模块见证失败和旧接续超过墙钟上限。v38 的 ARM64 原撤权载体执行量为 1,893,364 / 1,000,000 ticks，明确超出 16 ms。更早的两次同处失败没有记录执行量，无法区分执行超限与墙钟超限。v37 的一次等待失败只报告了 `progress wait`，不据此判定具体原因。全部失败保留，未扩大时限。

定稿快照 v40 在宿主 CPU 37、39、43 上按单核 2 GiB 来宾串行引导。首轮 Receive、四模块、普通各 3 / 3 通过，全部离线复核通过。普通镜像未接根盘，仅复核标准用户态 IPC 和诊断隔离。一次通过不能证明持续负载下的时限保证。三套三架构镜像共用内核 FatELF `f397ef9628edb4a2d076e2f1407784c97ec843093ca6152c9db0dfbe9e112759`。Receive 的 ESP 镜像 SHA-256 为 `a0fe14c79ac85ba1f1e2b08b2d94ce86be2ebe89354d4ae00a4d162fda247852`。下表单位均为毫秒，取每个架构一次定时等待及其四次等待场景许可。空闲区间从交接计时器开始，故短于线程发出请求时设定的 40 ms。重新查询还受首主体预算日历约束。

| 架构 | 空闲区间 | 定时器返回晚于截止 | 重新查询晚于截止 | 最大单次执行量 | 最大单次墙钟 |
| --- | ---: | ---: | ---: | ---: | ---: |
| ARM64 | 28.586 | 0.388 | 19.671 | 5.980 | 60.281 |
| RV64 | 34.843 | 0.235 | 29.503 | 5.756 | 51.058 |
| AMD64 | 27.991 | 0.147 | 19.413 | 5.898 | 60.094 |

### 0503 订阅和有限等待（v14）

[受控载体](../../kernel/arch/src/carrier/wait.rs)在签名 Receive 诊断的两次 Wait 预约上分别为线程创建通知。启动管理方核对 CSpace 管理根的 CREATE 和 BIND 权限、分区、对象与线程本地空间，使用每份 16 个 OID 预约中的第六个。第四个本地句柄只授予 WAIT 和 SIGNAL。每个载体持有一个常驻的 `ipc::Notification<1>`。原 StartInfo.notify 仍只具 Q 和 WAIT，用它登记 0503 会返回 DENIED。

[Watch](../../kernel/core/src/carrier/watch.rs) 在一个临界区内检查运行代次、Thread.self、WAIT、空间实例、主体、票据和通知 SIGNAL。一次最多登记一张待决票据，持有一份 SIGNAL 引用。重复登记同一票据会替换掩码，失败保留原绑定。容量耗尽时仍先检查票据归属和时效，已终结的票据会立即通知。超时保留订阅。调度器处理本地排空依赖归还时，先通过原票据发布终局，再置位和推进通知序号，最后发布就绪。撤权时先解除订阅，避免旧回调继续发送。

诊断核对首次超时为 `bits=0 seq=1`，同一票据在下一次等待中完成时仅发送替换后的位 4，序号为 2。重复查询不再通知。终结后连续两次 0503 置位 16，即使位已置位，序号仍须推进到 4。0702 和零截止时间的 0703 核对只清除匹配位、旧序号可返回零位、相同序号无命中为 AGAIN。0502 后旧票据不得再发提示。另一主体阻塞中撤权，通知必须保持初值。复核脚本根据 `WATCH_EDGE` 和 `WATCH_EXIT` 检查主体、票据、通知 OID、位及序号。覆盖范围限于上述受控载体，未测 0703 睡眠、首主体 0419 订阅、多核并发投递或 Go select。

#### v14 启动实测

[逐次记录](watch-v14.json)列出三份内核的介质、索引与 39 份串口摘要。2026 年 12 月 25 日以单 vCPU、2 GiB、TCG 串行引导。普通 UEFI 对照不挂根卷。原生诊断的每份执行预算为 16 ms，共同墙钟截止为 250 ms。四模块仍按自己的许可和时限验收。每次启动后都用 `fsck.fat -n` 检查 ESP。

| 内核 | 原生 | 四模块 | 普通 | 合计 |
| --- | ---: | ---: | ---: | ---: |
| 初版 debug | 3/6 | 3/3 | 3/3 | 9/12 |
| 增加计量后的 debug | 3/6 | 3/3 | 3/3 | 9/12 |
| release | 9/9 | 3/3 | 3/3 | 15/15 |

两版 debug 都有一架构首轮未通过。初版 RV64 一次触发复合断言、一次执行量超过 16 ms，AMD64 一次墙钟超限。增加计量后 RV64 一次墙钟超限，另一次离栈时已过等待截止 9.5177 ms，ARM64 一次在后续扫描检查截止时失败。没有足够证据把这些失败都归因于宿主负荷。

release 首轮九次全部通过。随后沿用同一套签名介质，两轮独立原生复跑各通过三次，分别复核。普通、原生和四模块共用内核 FatELF `56b0db39f78c9eb2e0bf1aa131cc1e1e3ac4fadaf55709a9948e9ac5d07d4631`。三组均未改变 QEMU 时钟或验收阈值。以上只覆盖受控诊断。

复建优化版时，对 `cargo xtask --offline go-diagnostic` 和 `go-chain-diagnostic` 追加 `--release`，对应的 `tests/boot/go_runtime.py` 和 `go_chain.py` 在生成或复核记录时也使用 `--release`。普通对照使用 `cargo xtask --offline media riscv64-uefi-release aarch64-uefi-release x86_64-uefi-release`。省略优化选项仍走原有 debug 路径。

### 0703 有限阻塞等待（v15）

[Watch.wait](../../kernel/core/src/carrier/watch.rs) 先按 0703 的序号和掩码查询。无命中时，零截止返回 AGAIN，已到期返回 TIMEOUT，需要真正阻塞的无限等待返回 UNSUPPORTED。有限等待在载体锁内预约停驻、固定 WAIT 并登记。睡眠标识只在内核中传递。0503 的 SIGNAL 引用与本次 WAIT 引用分别结算。

[原生诊断](../../kernel/arch/src/carrier/wait.rs) 保留 v14 的 0501 等待，另用两个 040A 主体验证以下顺序。每次成功启动记录 32 份 `NATIVE_SLICE`，新增的四份中，16398 使用三份，16399 使用一份。

| 主体 | 0703 结果 | 核对内容 |
| --- | --- | --- |
| 16398 | 40 ms 到期，返回 -12 | 位为 0，序号为 1。0501 和 0502 仍返回 AGAIN，保留订阅。 |
| 16398 | 再等至多 100 ms，信号唤醒 | 0503 替换后的位 4 被消费，返回匹配值 4、序号 2。查询剩余位为 0。0502 只结清一次，旧票据不能再订阅。 |
| 16399 | 阻塞中撤权 | 旧唤醒返回 STALE（-6），原栈不再恢复。位为 0，序号为 1。 |

两次退出均核验四个固定槽可重新使用，`NOTIFY_EXIT` 记录 `pins=0`。信号先到时，已经消费的结果与原等待标识一起保存。WAIT 权限随后被撤销也不会覆盖成功回复。撤销先到时则释放固定引用并拒绝迟到的唤醒。核心测试覆盖两种顺序。本次仅覆盖单核、每个受控载体一项有限等待，未验证多核并发、无限阻塞、首主体 0419 订阅或 Go select。

#### v15 优化版启动实测

[逐次记录](watch-v15.json)列出 2026 年 12 月 26 日的输入、三张磁盘及其 ESP 分区、索引、模块和 14 份串口记录的 SHA-256。三张磁盘的内核 FatELF 均为 `19cc9cefc1584655e8548720d4551f1cbb440453b26ebe878b6c343b950978aa`。从 GPT 提取的三个 ESP 各通过一次 `fsck.fat -n`。采用 TCG、单 vCPU、2 GiB 内存，逐次启动，不挂根卷。

| 组别 | 结果 |
| --- | --- |
| native、native2 | ARM64 两次均在首个原生探针超时，脚本随即停止。 |
| native-extra | 独立调用同一脚本的 `boot` 与 `verify`，RV64、AMD64 均通过。 |
| native3、chain、ordinary | 三架构各三项，共九次通过。两份诊断报告均通过离线复核。普通启动通过用户态 IPC，未出现 WATCH、NOTIFY、PROGRESS 或 CHAIN 标记。 |
| ordinary-initial | AMD64 客体已 PASS，额外的宿主过滤器误拒通用自检 CARRIER_CHECK、GO_RUNTIME_CHECK。排除此条，修正过滤器后重跑全部普通对照。 |

两次超时均为主体 16384，实际执行分别为 1,823,924 和 1,197,504 ticks，上限为 1,000,000 ticks，均为 `wall=false`。原生探针和等待许可沿用 16 ms 执行上限与同线程共用的 250 ms 墙钟截止。签名 LLGo 和四模块的许可与时限也未调整。前两次宿主进程可用 CPU 34–37，第三次仅用 CPU 37。三次均使用同一张 Receive 镜像，未改 QEMU 时钟。现有记录不能确定超时原因或排除再次发生。

#### 复建和复核 v15

从保留历史提交的仓库根目录运行。先备好离线 Cargo 缓存、LLGo、GenFw 和三架构 QEMU 固件。隔离目录仅共享工具，使用独立签名密钥。下列 Bash 命令用 `git show 7ec2006:路径` 取出十个历史覆盖文件并按清单核验，其他源码来自 `b7b50b5`。重新签名后应以本次产物复核报告，旧摘要只标识当时的构建。

```bash
set -eo pipefail
repo=$PWD
work=$(mktemp -d "$repo/target/v15.XXXXXXXX")
manifest=docs/implementation/watch-v15.json
git archive b7b50b5 | tar -xf - -C "$work"
python3 - "$manifest" "$work" <<'PY'
import hashlib, json, pathlib, subprocess, sys
inputs = json.loads(pathlib.Path(sys.argv[1]).read_text())["inputs"]
for name, expected in inputs["sources"].items():
    content = subprocess.check_output(["git", "show", f"7ec2006:{name}"])
    assert hashlib.sha256(content).hexdigest() == expected
    (pathlib.Path(sys.argv[2]) / name).write_bytes(content)
PY
export GLENDA_X86_HOST="$repo/target/x86-host/usr"
export GLENDA_LLGO_REV=36993b18d86e4b77221249972831fdeec2773038
export CARGO_BUILD_JOBS=4 GOMAXPROCS=4
cd "$work"
mkdir -p target/host
ln -s "$repo"/target/host/{tools,llgo} target/host/
taskset -pc 34-37 $$
cargo xtask --offline go-diagnostic --release
cargo xtask --offline go-chain-diagnostic --release
cargo xtask --offline media riscv64-uefi-release aarch64-uefi-release x86_64-uefi-release
python3 -B tests/boot/go_chain.py --release --output chain
python3 -B tests/boot/go_chain.py --release --review chain
taskset -c 37 python3 -B tests/boot/go_runtime.py --release --output native3
python3 -B tests/boot/go_runtime.py --release --review native3
```

宿主 CPU 编号为本次实测值。复现前两次尝试的运行条件时，去掉 Receive 命令的 `taskset -c 37`，为每次 `--output` 指定新目录。普通对照使用 [media.inspect(release=True)](../../tests/boot/media.py) 读取磁盘，对每个 ISA 调用 `firmware(arch, disk, tmp, 1)`，以 90 秒超时保存串口，用 `check_rootless(arch, 1, log)` 验证。另检查普通日志无上述四类标记、Receive 无 CHAIN、四模块无 WATCH、NOTIFY 或 PROGRESS。

### 回收与卸载

签名目录只准入一个诊断角色。它在同一次启动中装载、排空、卸载 16 轮。每轮都重新校验模块、重定位并建立临时页表。跨轮保留代次、页表占用和旧任务、等待、分配句柄。v19 另保留已释放的读者和回调令牌及拒绝计数。这些记录均不包含地址。从第二代开始，建立新等待后尝试上一代事件、任务恢复和分配读取，三项均须返回 `Stale`。恢复检查若误入回调会立即失败。

[执行器退役](../../runtime/go/src/lifecycle.rs) 在首个任务仍有活动帧时先关闭新接纳，拒绝卸载并保留两个恢复入口。已接纳任务继续运行。最终退出时确认任务表、帧池、暂存根已空，等外部登记排空后断开 LLGo 和通道恢复入口，拒绝重复退役，再由模块断开通道与载体全局引用，并在撤下映射前复查这两项为空。恢复原页表后清空整个临时区域，逐页检查全部 3,276,800 字节。每个 `GLENDA:GO_RETIRE` 记录代次、临时页表高水位及清零字节数。同一启动内 16 次高水位必须相同。检查范围只包括本诊断的固定堆、执行器、受控登记和暂存区，未测量整个系统内存或并发类型读者。

[固定容量堆](../../runtime/go/src/heap.rs) 位于专用 RW/NX 页，采样区和栈之间保留未映射保护页。启动 CPU 独占四个两字槽，按位图精确扫描并在释放时清零。LLGo 收到的参数指向首个分配的第二个字。其第一字引用另一活对象，后者的标量与垃圾地址相同。另两个对象构成不可达环。

| 检查点 | 受管根来源 | 回收数量 |
| --- | --- | --- |
| 分配父帧 | LLGo 影子根中的内部指针 | 2，随后检查旧句柄失效，原址分配得到零值 |
| 首次挂起 | 任务表与父子帧 | 1，回收刚复用的槽 |
| 再挂起 | 同一帧对和新等待 | 0 |
| v18 再挂起后的增量标记 | 再次枚举挂起帧，沿用内部指针 | 本轮 0，随后用全停顿参照收集器回收 2 |
| 模块注销 | 无存活根 | 2，堆为空 |

#### 挂起期间的增量标记与写屏障（v18）

[载体检查](../../kernel/arch/src/leaf/receive/mark.rs) 在每代 `GO_RESUSPEND` 后、`GO_TRANSFER` 前执行。已签名的 LLGo Receive 保持挂起。堆所有者从真实父子帧枚举一条内部根，核对它指向根对象第二个字，再用 [MarkCycle](../../runtime/go/src/heap/mark.rs) 独占借用四槽堆。白色表示尚未发现，灰色表示等待扫描，黑色表示扫描完成或本轮新分配。每槽至多入队一次。

1. 在存活子对象上临时接入旧对象。初始根置灰时，子对象仍为白色。在本轮分配第四个对象，确认它在分配时标黑。按类型复制根对象的两个字，核对新对象中存有子对象地址和标量 11。复制屏障使子对象转灰。
2. 在扫描子对象之前核对旧对象仍为白色。按预期分配身份和偏移删除旧边，检查旧对象变灰。每次只扫描一个灰对象，两次之间按类型清零第四个对象，读回并统计两个零字。
3. 结束停顿重新枚举同一挂起帧，处理最后一个灰对象，检查所有活槽内的受管边。本轮保留四个对象。紧接着用同一根做全停顿清扫，回收两个已断开的临时对象。分别用两个旧句柄尝试写入子对象，均须得到 `Stale`。核对原根和子对象后，第二载体才恢复 Receive 并返回 42。

`GO_MARK` 按代次记录根数、分配与两种屏障的颜色检查、实际步数、清零字数、增量清扫数、保留数、参照清扫数和拒绝次数。宿主单测还按七种扫描预算与参照收集器对照，覆盖内部边、貌似地址的标量、类型失配、坏边、取消和原址复用。取消保留已经完成的写入，放弃本轮清扫。

该路径由单一所有者在 Rust 写入和标记步进之间协作式交错。预期值替换由独占借用串行化。未验证硬件原子更新、LLGo 自动插入写屏障、跨核并发标记、并发清扫或全系统停顿。开始和结束时须由外部提供完整根及保活引用。原有 `gc` 计时只测首次挂起时的全停顿回收，未计入这段新增检查。

#### v18 优化版启动与 v17 回放

[逐次记录](mark-v18.json)保留 2026 年 12 月 26 日的源码、工具、镜像、ESP 分区、索引、内核和串口摘要。七个覆盖文件与主工作区逐一核对，工具摘要与 [v17](select-v17.json) 一致。三个 ESP 各通过一次 `fsck.fat -n`，内核 FatELF 逐字节相同，SHA-256 为 `2fe628d271b7e830537ac1ff6b811f7cb54934c3862c407f58dd304b7132302c`。在宿主 CPU 37 上串行运行 TCG，单 vCPU、2 GiB、无根卷。三架构的 Receive、四模块和普通 UEFI **首轮 9/9 通过**，每份日志均有唯一的 `GLENDA:APPROVED` 与 `GLENDA:PASS`。三份 Receive 各验证 16 代标记、跨栈接续、返回 42 和卸载，合计 48 轮。四模块各有 5 份许可记录，普通启动完成用户态 IPC，二者均无 `GO_MARK`。

| 目标 | v17 单片最大运行 ns | v18 单片最大运行 ns | v17 分派累计墙钟 ns | v18 分派累计墙钟 ns |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 8,357,424 | 8,300,496 | 238,932,272 | 219,378,880 |
| RV64 | 7,972,300 | 7,766,100 | 209,444,400 | 208,748,200 |
| AMD64 | 10,569,972 | 48,234,613 | 260,103,943 | 639,157,664 |

单片最大值取各次 Receive 的全部 38 份原生许可记录，分派墙钟只累加主体 16391、16392 的片段。两版均按原有预算验证。增量标记发生在这些片段之后，表中差值不能用来估算屏障成本。v18 的两个诊断报告均通过独立离线复核，31 项宿主验证器测试通过。三份 v17 串口结合旧镜像和旧构建显式复核通过，v18 默认校验逐一拒绝缺少标记的旧记录。

在 v18 树中运行以下命令复核旧产物。将 `v17` 设为保存旧构建与报告的目录，使用上面脚本重建时将末尾目录改为 `"$v17/go_runtime"`。

```bash
python3 -B tests/boot/go_runtime.py --target "$v17/target" --release --legacy-v17 --review "$v17/results/receive"
```

#### 任务退出后的布局读者与回调（v19）

[执行器](../../runtime/go/src/lifecycle/pins.rs)为每个实例保留两个 `u64` 登记槽，分别容纳一名布局读者和一份 Receive 回调。零表示空槽。成功登记从常驻计数器取得非零序号，计数到顶后拒绝再发号。旧令牌即使被复制，释放一次后也不能读、调用或释放复用该槽的新登记。计数器使用 Relaxed 原子操作分配身份，执行器的所有操作仍由一个所有者串行执行。普通任务和等待的序号不受影响。

[签名模块载体](../../kernel/arch/src/leaf/receive/pins.rs)在首次真实挂起后取得读者，核对等待代次、任务、父子帧和恢复入口后登记回调。令牌不含函数指针。读者只能取得无地址的布局快照。回调通过原有受信适配器重新核验帧对，进入已验签的 LLGo 恢复路径。第一次恢复时通道尚无数据，任务再度挂起。第二个等待收到结果后，第一份回调必须拒绝重放，随后由第二载体完成接续。

当任务表、暂存根和帧池全空，仍有两项登记，退役必须返回忙。读者此时读取 32 字节布局、32 字节指针前缀和位图 `0x09`。奇数代先注销回调，确认读者独自阻止退役且仍可读。偶数代先释放读者，确认回调独自阻止退役。两项均释放后再次拒绝创建任务、申请读者和登记回调，随后才允许退役。已释放令牌的读取、释放、调用和注销各拒绝一次。从第二代开始，在新登记仍有效时对上一代令牌重复这四项检查。

每代唯一的 `GO_PINS` 位于 `GO_RETURN` 和 `GO_GC` 之间，记录布局、重放拒绝数、关闭接纳后的三项拒绝、单独阻止退役的登记类别，以及本代与上一代的失效检查计数。此记录只证明执行器退役。后续 `GO_RETIRE` 另核对映射退役和清零。范围限于固定 Receive 描述和一对已登记持有者，未覆盖任意 Go 类型、独立并发读者、通用回调调度或 SMP。

#### v19 优化版启动与 v18 回放

[逐次记录](pins-v19.json)包含 2026 年 12 月 26 日的基线提交、七个覆盖文件、789 个文件的整树清单摘要、工具、镜像、分区、索引、内核和九份串口的 SHA-256。三张 ESP 均通过 `fsck.fat -n`，内核 FatELF 逐字节相同，摘要为 `3ef9eb53a6f9b02e5a2ca3c8379126ac923001c05f3edd5e81736b0b292496a6`。Receive 模块容器摘要与 v18 相同，均为 `9e832b7c9bb72014f5ba2228e186b5b15b55dde8f547d2bead28c7fbffb7cdcc`。本轮改动保留原签名叶 ABI、栈布局和执行预算。

在宿主 CPU 37 上串行运行 TCG，单 vCPU、2 GiB、无根数据盘。三架构各启动 Receive、四模块和普通 UEFI，**首轮 9/9 通过**。每次启动均有唯一的 `APPROVED` 和 `PASS`。Receive 共完成 48 轮装卸，读者、回调各单独阻止退役 24 次。每轮清零 3,276,800 字节，每架构的临时页表占用在 16 轮中保持不变。四模块每次有 5 份原生许可记录，普通启动完成用户态 IPC，两种对照均无 `GO_MARK` 和 `GO_PINS`。两套诊断报告通过独立离线回放，32 项宿主验证器测试通过。

| 目标 | v19 页表字节 | v18 单片最大运行 ns | v19 单片最大运行 ns | v18 分派累计墙钟 ns | v19 分派累计墙钟 ns |
| --- | ---: | ---: | ---: | ---: | ---: |
| ARM64 | 40,960 | 8,300,496 | 9,380,448 | 219,378,880 | 230,775,744 |
| RV64 | 36,864 | 7,766,100 | 7,846,200 | 208,748,200 | 209,191,800 |
| AMD64 | 40,960 | 48,234,613 | 8,445,535 | 639,157,664 | 202,112,868 |

计量口径与 v18 相同，单片最大值覆盖 Receive 的全部 38 份原生许可，分派墙钟只计主体 16391 和 16392。外部登记检查在这些片段之后执行，表中差值不能用来估算登记成本。v19 对保存的 v18 三架构镜像和日志执行显式复核，默认版本对三份旧串口均拒绝。将 `v18` 设为旧构建所在目录，按上面的脚本复建时将报告目录改为 `"$v18/go_runtime"`。

```bash
python3 -B tests/boot/go_runtime.py --target "$v18/target" --release --legacy-v18 --review "$v18/results/receive"
```

### 双载体接续与端点结算

每代的第一个任务挂起后，第二个任务在原载体上完成即时接收并退出。两任务同时存在时再申请任务须返回容量不足，首个任务的两层帧和内部指针仍须可扫描。第一次唤醒在原栈重新挂起。最终唤醒借用第二个载体的栈、TLS、影子根和输出槽执行同一 LLGo 恢复入口。模块全局通道登记保持不变，C 桥在返回前恢复原载体指针。原栈与第二栈的可用空间分别为 52 KiB 和 56 KiB，低于 48 KiB 则拒绝装载。页表检查两端和中间的三个未映射保护页。普通叶模块和四模块诊断仍走原单栈路径。

[核心 Channel](../../kernel/core/src/ipc.rs) 接受一份真实发送记录。原接收主体领取请求并保留回复 ID，只把标量 31 交给等待中的 G。重复通知须被拒绝。第二载体计算出 42 后，原执行路径检查错误主体、错误实例均不能回复，随后由原主体成功回复一次，重复回复失败。发送端读取唯一完成项并确认，核对提交、完成、确认游标均为 1。每代只接受一次完整的 `GLENDA:GO_TRANSFER` 标记。这里使用单个启动 CPU 串行切换两个运行时载体，不覆盖两个独立 040A 线程或跨 CPU 并行调度。

### 诊断计时与证据

前两代每项预热一次，再记录 1,000 个样本。即时路径覆盖创建任务、调用生成代码、核对结果和退出。单次挂起额外覆盖一次发布、通知、恢复和释放。两者使用预留的两个 32 字节帧槽。GC 路径在首次挂起时反复构造不可达环，仅计入任务根枚举、检查、标记、清零和存活核对，建环在计时外。计时区间内不打印日志。每组结束后按序统计第 500、990、999 和 1,000 项及总计数。ARM64 使用 CNTPCT_EL0，RV64 使用 time，AMD64 使用 TSC。结果受模拟器、调试构建和宿主调度影响。只在同一架构和配置下复测，不跨架构比较原始计数。

[验收脚本](../../tests/boot/go_runtime.py) 要求每份新日志携带机器号与已签名 boot.index 的 SHA-256，并按顺序核对三条原生线程记录、两条接续记录、两条原主体停止恢复记录、四轮同核普通分派、五轮标量选择及其结算、五轮 Go 策略决策、38 次许可计量（含两次扫描、四次 0501 和四次 0703 等待场景许可）、两组各三次等待交接和状态核对、四次退出、16 代事件与逐代增量标记、外部登记和退役检查、六组计时、每代排空和实际卸载、最终用户态 IPC 及 `GLENDA:PASS`。报告 `diagnostic.json` 的版本为 `glenda-go-runtime-v19`，`boots.<arch>.metrics` 依次记录两轮 immediate、suspend、gc。离线复核校验摘要、计时分位顺序及总计数的可行范围。报告仅保留聚合值，不能从中还原每个样本，且报告自身无独立签名。

v9 使用 `aea25db` 的隔离树和本次改动。Receive ESP 的 SHA-256 为 `7f01de339d496ee664c7483c0b470ac8c584c6dcfee89ffb2d061e57291a3b07`，普通 UEFI、Receive 和四模块诊断的内核 FatELF 的 SHA-256 均为 `f9381b3e73cecf700c9bbd133cb76c9960092cf9b9a482227df631d6b46269b3`。三架构每次启动均完成上述三轮、16 代装卸和用户态 IPC。保留单份许可 64 ms 执行上限，分派双方在恢复时沿用各自第一次许可的 2 s 墙钟截止时间。下表只统计本次 12 份分派许可的运行记录，所列墙钟累计不含许可之间调度器本身的时间。

| 目标 | A 累计执行 ms | B 累计执行 ms | 单份最大执行 ms | 墙钟记录累计 ms |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 12.549 | 11.115 | 5.615 | 276.239 |
| RV64 | 12.867 | 11.588 | 5.264 | 267.147 |
| AMD64 | 11.370 | 11.229 | 5.337 | 228.840 |

v8 在延续 v7 的隔离树中完成三架构串行复验。每个架构均按 B、A、B、A 取得四次独立许可，记录唯一的 `NATIVE_DISPATCH`，随后完成 16 代模块装卸及用户态 IPC。诊断 ESP 的 SHA-256 为 `cf1b9ae1dda37038491ab17853fdca12a218059e5082f1b7f5928ddf0e37a5d2`。同树普通 UEFI、单模块和四模块诊断的内核 FatELF 的 SHA-256 均为 `21ab234adf22810a9d10c20a565dd6e2ef31773b1918b9ee839d0002ac6b9cea`。该树没有合入同期原生 Invoke 的新增路径。

v7 在同一隔离树和同一张 ESP 上连续完成两轮三架构串行复验。六次启动均完成停止、恢复和后续 16 代装卸。ESP 的 SHA-256 为 `89e85581ef2cebc517e47e02a64c48b6deb0491e175faaf63989df0808cfe8ca`。普通 UEFI、单模块及四模块诊断的内核 FatELF 的 SHA-256 均为 `136186183c0a81da013cdb9cabe323986110c9a962d39871bb9848ed7c3ca52f`。下表列出每个架构十次 LLGo 执行许可中的观测最大值，不能推断最坏情况时限。

| 架构 | 执行时间最大值（ms） | 墙钟时间最大值（ms） |
| --- | ---: | ---: |
| ARM64 | 15.033424 | 150.275376 |
| RV64 | 13.319100 | 139.672500 |
| AMD64 | 61.534350 | 619.778581 |

v6 在同一隔离树同步提交 `582f967` 的 IPC、SMP 握手与测试后，三种架构均通过 M1 退出后的接续、每架构 16 代装卸以及用户态 IPC。诊断 ESP 的 SHA-256 为 `d840d0ed76efbbb2eee522179e9b6c84bdbba8414bd0b287bb785d26db1d5c0e`，同树普通 UEFI 和诊断内核 FatELF 的 SHA-256 均为 `554f970c90a47ff5e87f712fea3c90741230324d4c96d8fb7dcf929a67b76438`。单核验证没有触发额外 CPU 的握手。

v5 隔离树中三种架构均完成三条 Native Carrier 路径、16 代装卸和用户态 IPC。诊断 ESP 的 SHA-256 为 `288498492731d8ae4ab28afae3d205e69f5d59d23a8241be92b6c84ac283f7c2`。同树普通 UEFI 与诊断内核 FatELF 的 SHA-256 均为 `5d5556f94f401c81ff3e23b0efbff4a9ed6c07f7d21deb968b53b17f82bac1dd`。隔离树没有包含同期其他分支的 IPC 和 SMP 变更。

v4 隔离树串行复验使用同一张 ESP，SHA-256 为 `bc9f474777531df7d2805490489254022b228e599cfc9bacf65e50a1d929b74a`。ARM64 和 AMD64 的临时页表高水位均为 45,056 字节，RV64 为 36,864 字节。每个架构的 16 轮读数相同，48 轮均通过整区清零复核。同树普通 UEFI 与诊断内核 FatELF 的 SHA-256 均为 `04fbd75c6d5b3662dcfd3cfa4a6f3eabd04cda479f9afcb52d7775022db944e7`。该树复用了前次隔离构建缓存和独立开发密钥，没有合入其他并行开发的内核改动。

早期单载体 v2 三架构串行验证使用独立开发密钥，诊断 ESP 的 SHA-256 为 `e475c2deb847be54d54f53fff7a9825df928208824025c84349f2cfa1875bff0`。同一隔离工作目录另行构建普通三架构 UEFI 媒体，各架构 kernel.elf 与基础版本逐字节相同，两份内核 FatELF 的 SHA-256 均为 `a8d0c2a0a6f819549c099e5ce74b69f8cfbd62f339dc8afe39dd89a071d5b2f8`。更换密钥或源码会改变摘要。

用当前脚本复验未含标量选择的 v16 优化版记录时，使用 `python3 tests/boot/go_runtime.py --target 旧构建目录/target --release --legacy-v16 --review 旧报告目录`。在 `d86c4c2` 的 v16 脚本下直接复核，无需兼容开关。

用当前脚本复验未含领取后放弃的 v15 优化版记录时，使用 `python3 tests/boot/go_runtime.py --target 旧构建目录/target --release --legacy-v15 --review 旧报告目录`。在上面的历史 v15 构建树内直接使用当时的脚本，无需兼容开关。复验没有 0703 阻塞等待的 v14 使用 `--review 目录 --legacy-v14`，优化版同时加 `--release`。复验没有 0503 订阅的 v13 使用 `--review --legacy-v13`。复验没有有限等待的 v12 使用 `--review --legacy-v12`。复验没有 0419 票据的 v11 使用 `--review --legacy-v11`。复验沿用首主体许可的 v10 使用 `--review --legacy-v10`。复验没有暂停策略的三轮分派使用 `--review --legacy-v9`。复验单笔普通分派使用 `--review --legacy-v8`。复验原主体恢复结算的 v7 报告使用 `--review --legacy-v7`。复验 M1 退出后接续的 v6 报告使用 `--review --legacy-v6`。复验仅含原生线程三条记录的 v5 报告使用 `--review --legacy-v5`。复验未含 Native Carrier 的 16 代记录使用 `--review --legacy-v4`。复验早期双载体两代报告使用 `--review` 与 `--legacy-v3`。复验上述单载体回收报告时使用 `--review` 与 `--legacy-v2`，当前双载体报告不接受该选项。原单次装载报告没有版本字段。仅在 `--review` 复验旧镜像时显式增加 `--legacy-v1`，并用 `--target` 指向当时的产物。旧版 ESP `3c7f2ec8d95e1fc2a61dc8f57980542747dd1898a93c458835b74bfe60194726` 不提供跨代失效、实际堆回收或计时证据。

## 四模块嵌套调用诊断

```sh
cargo xtask --offline go-chain-diagnostic
python3 -B tests/boot/go_chain.py --output target/reports/go-chain
python3 -B tests/boot/go_chain.py --review target/reports/go-chain
```

这个命令使用与 Receive 相同的三种 UEFI 基础预设。[授权校验](../../runtime/module/src/lib.rs) 限定独立签名域 `Glenda/1/7/kernel/go-chain-v1`，只接受 ID 2 至 5 按序对应 `go-chain-a` 至 `go-chain-d`、内核模式、无常驻绑定的完整目录。签名同时覆盖基础内核和四个按角色排序的模块容器。普通产品和单模块诊断的授权不能复用。

[受限绑定生成器](../../tools/xtask/src/chain.rs) 用共享 IDL 编译器解析 [Step 契约](../../tools/llgo/testdata/chain/step.idl)。只接受一个以 `u64` 为输入、输出的标量方法。值 0 在这个诊断契约中表示无法继续。A 和 C 最多调用一次下游，B 在首次调用成功返回后可再次进入 C，D 直接计算。每个 Go 实例分别编译成独立 PIE，只有 [C 转发层](../../tools/llgo/testdata/chain/gate.c) 可见当前载体地址。Go 只能调用固定的上下文检查和标量方法，不能指定主体、端点、指针或入口。

[编译检查](../../tools/llgo/check_chain.py) 只保留手工审查过的四个确切 LLGo 函数体。加入隐式分配、栈增长、间接回调或环路的变体须被拒绝。检查链接后 `.stack_sizes`，要求 Go 处理函数、C 入口和 C 网关均有记录且合计不超过 256 字节。更换编译器需要重新审查。这不构成通用调用图证明。

[内核诊断](../../kernel/arch/src/leaf/chain.rs) 把四份签名 ELF 分别放在暂存区四个不重叠的子区，检查可执行入口并建立 W^X 映射。A 通过 040A 登记、0522 就绪和受控激活进入带双侧保护页的独立 64 KiB 栈，B、C、D 均未创建线程。每个下游调用复用该栈并检查实际 SP、父帧、输入快照和发送、接收授权。原链使用独立的四个 CSpace。v8 的竞争线程另有自己的 CSpace。各空间内的同值 H 指向各自的授权，下一跳由受保护记录选取。发送和接收租约在对应帧退出时释放。

[端点客户端](../../kernel/core/src/cspace/endpoint.rs) 在 Rust 内记录空间实例、主体、完整 H 与可淘汰的节点索引。命中时复核授权记录身份、来源链和现有权位。淘汰后从原空间按 H 查找。关闭和缩权复用 CSpace 语义，缓存不保活已关闭的槽。宿主测试还覆盖 BUSY、派生、撤源排空、容量和空间重建。

- 输入 1 时观察到 A → B → C → D → C → B → C → D → C → B → A，返回 18。两次执行 C 时都请求撤下仍有活跃帧的 B，两次均返回 BUSY。
- 在首次进入 C 的运行时检查点读取已有首主体预算补充计数。等待真实时钟 IRQ 后，复核同一 SP、活动链与两份父帧。普通和淘汰缓存两条路径各验证一次，超时即失败。诊断不操作定时器、中断屏蔽或预算参数。
- B 已记录一次副作用时，分别注入直接环、派生别名环、独占额度占用、帧池不足、栈额度少一字节和误用 A 的缓存凭据。每次只出现 A → B → A，结果为 0，B 没有重放。撤销限制后复用同一组授权和帧池，按刚好足够的栈额度再跑完整链。
- 这些容量负例通过缩小本次可用资源上限注入。Rust 网关和退出路径各留 16 KiB 诊断余量，未静态证明全部 Rust、异常和中断路径的最坏栈用量。禁止据此开放生产入口。

早期 v1 记录使用 `--legacy-v1 --review`，仅在首主体上执行。在隔离构建树中使用 `11d60b1` 时期的内核与这批诊断改动，未合入后续 Q35 BAR 修复。三架构串行复验的 ESP SHA-256 为 `99fc61ad0ea3d9ef3df043e3db01e9deeb6fde3364f604d5ff64145c77982bae`。四模块、Receive 与普通 UEFI 的内核 FatELF 均为 `a7ba4b07cc9823b36a2ebf79595cc2e8e64579a8e683e4f3db73fa399f7be243`。报告检查十二个实际模块、三个内核切片、签名目录、机器号和完整事件顺序。只采用包含 `GLENDA:CHAIN_IRQ` 的最终版本。

### 单载体嵌套调用

v2 记录使用 `--legacy-v2 --review`，验证 [040A 载体](../../kernel/arch/src/carrier/call.rs) 的同一线程、执行代次、CPU、地址转换根、硬件 TLS 和授权时间。每次进入网关和切换有效主体时均复核计时与身份。下游尝试通过原生 Invoke 使用 A 的私有 self 时必须得到 DENIED。A 正常返回后经 0526 退出并排空。首主体补充预算的 IRQ 仍能打断 C。A 的 64 ms 运行上限和 2 s 墙钟期限采用现有 LLGo 诊断参数，超过限制直接失败。

v3 记录使用 `--legacy-v3 --review`，再要求 [三个独占同步入口](../../kernel/core/src/carrier/call.rs)。调度器在切入 A 的栈之前使用受保护的管理句柄执行 0608，再关闭临时管理句柄。早期将登记事务放在载体栈上的尝试曾在 ARM64 触发异常，不采用该记录。每个端点在本次启动只可发放一次，未接入原生队列。预先登记的 Step 会话只允许一个标量方法，绑定下游服务、实际 CSpace 实例和当前线程代次。每一跳按有效主体重新取得 SEND 和 RECV，独立核对上游空间实例、直接来源、根来源、保护标签和本链单调序号。帧返回时归还并发名额和租约，撤回正在执行的 B 必须返回 BUSY。两次完整链各接纳五跳，六个失败用例各只接纳 A 到 B，共十六跳，结束后撤回全部三个同步入口。

v3 复验基于 `6fac987`、`84d9ab3` 的结构化提交参数和本次链改动。三架构 ESP SHA-256 为 `00adbdda07076316d0d0e573bfac0999791d13cd135813e26e18e1f020e78382`，内核 FatELF 为 `9df17e10b1963a9a12139d3c64d59774d035302705507ef183e3bdd81b7638ab`。ARM64、RV64、AMD64 的单次载体运行时间分别为 23.99、25.38、25.45 ms。它们只用于核对本次限额，不能作为吞吐或时延分位数。

上述 v3 路径限于同分区、单核和受信的固定签名角色。服务和入口在本次启动从不复用，根窗口保持初代。v3 只允许单个调用者，静态 C 桥接层与 Rust 适配器共同维护帧，尚未测试任意业务代码、动态重绑、独立截止竞争、跨区导入或故障恢复。所有模块处在同一特权映射中，私有凭据拒绝测试只覆盖受控网关。v3 的容量负测将同步名额调低到零，未启动竞争线程。

### C 内耗尽 A 的许可

四模块诊断的 v4 记录使用 `--legacy-v4 --review`。该版本只开放一次无锁等待区。在第一次进入 C 的受控检查点，适配器发布只读帧链并等待 A 的 64 ms 限额真正耗尽。[定时器入口](../../kernel/arch/src/carrier.rs) 按实际经过的运行时间结算。除这个检查点之外的耗尽和原墙钟超时都会停止诊断。不得通过等待区进入新的请求、领取 B 或 C 的许可或重置原有时限。

- [IRQ 续行](../../kernel/arch/src/carrier/call.rs) 在中断屏蔽下核对 A 的线程实例、C 的有效主体、两条活跃路由和原始 SEND、RECV 帧。保留原陷阱栈，切回调度器。通过 0523 完成停机票据后，再由 0522、许可和激活取得新时间片。线程序号从 5 到 9，线程 OID、执行代次、CPU、硬件 TLS、转换根和两个已接纳请求保持不变。
- 返回被打断的检查点前再核对整条链和原始墙钟截止时间。ARM64 使用向量保存的 ELR 和 SPSR。RV64 还恢复原始预算向量和 SPP、SPIE，首次仅恢复返回位的试验会在下一次定时器中断进入故障向量，已排除该记录。AMD64 在 IF 仍为零时恢复 APIC 预算标记，由 iretq 恢复 IF。检查点继续比较实际 SP，再按原有顺序返回。B 的副作用、两次访问 C、最终结果 18 和总共十六跳的要求不变。
- v4 使用与 v3 相同的隔离基线，加上 `0d47ff2` 的调用链和这次受控恢复改动。未并入后续用户态 Invoke 改动。ESP SHA-256 为 `6170e7595b9393512b5749c2872a066322737fcd4362e0d4026d8bcdfb8467cc`，内核 FatELF 为 `bb789a8538c466720c6238c169730ab809d8979126f536325fa5421332dba72c`。按 ARM64、RV64、AMD64 顺序，第一份许可的实际扣账为 64.045、64.033、64.095 ms，包含定时器中断送达偏差。第二份许可扣账为 32.020、13.166、25.470 ms。日志检查两次运行、先后次序、原始总时限和完整帧返回。
- 本次验证只覆盖 C 的一个受控检查点。尚未验证任意指令位置、持锁中断、跨 CPU、重复耗尽、保底暂停、撤权后放弃整链或故障恢复。

### D 入口撤销根线程

v5 记录使用 `--legacy-v5 --review`。本版在 v4 的十六跳和 C 内许可耗尽续行之后，再让 A 发起一次 A → B → C → D。最后这次调用在 D 的受信入口观察到 B 已执行一次副作用。此时三层帧都持有 SEND 和 RECV，尝试撤回三条活跃路由均得到 BUSY。只有本次终止实验的管理记录保存在常驻存储，运行中的模块仍使用 A 的原始栈。四个角色中没有另起线程的下游服务。

[受控管理动作](../../kernel/arch/src/carrier/call.rs) 撤销初始管理空间中 A 的 Thread 授权，验证旧句柄和旧执行代次失效，原栈仍活跃时进度查询只能得到 AGAIN。调度器接管现场并切回原地址转换根，确认载体不再执行后才允许 [后端排空](../../kernel/arch/src/carrier/host.rs)。此处没有向 D 返回结果，也不运行已撤权的祖先代码。v5 用撤权退出替代原先的正常 0526 收尾，正常退出仍可用 v4 记录复核。

- [逐帧结算](../../kernel/arch/src/leaf/chain.rs) 从最内层开始，逐笔复核根、直接来源、线程、标签和序号。常驻适配器沿 D、C、B 顺序处理第 19、18、17 笔请求，分别释放接收租约、封闭入口、取走 UNKNOWN（-20）并释放发送租约。再次读取同一终局或撤回同一入口必须返回 STALE。三笔共释放六份在途租约。此前的副作用保持一次，没有回退、重新执行或写入新窗口。
- 完成后复用原有栈、TLS、窗口、页表清零和管理票据结清检查，再卸载四个模块。无法核对的现场进入隔离失败路径，不允许重新激活。此次只测受信管理者在 D 入口撤销根线程。未注入硬件异常、未验证任意位置的中断撤权、业务取消、逐层 STW、动态重装或受损堆恢复。
- v5 沿用 v4 的独立构建基线以及 `44c5240` 中的中断续行，未包含 `7ea7bda` 的 AMD64 Invoke 改动。三架构 ESP SHA-256 为 `c23429fffc7fc3333616db86ae84f4be06bcd3ecdde299d4153244dc35322f77`，内核 FatELF 为 `e07eef09c1df1f80874835c5acb1d8e6f604d6bf91af5ff7a4024f0c34e95cd4`。三份串口记录均须出现 `CHAIN_REVOKE order=432 unknown=3 effects=1 replay=0`，同时核对全部十九跳、三次路由撤回、两份许可计时及最终排空顺序。

### 受审原生桥接层的逐层暂停

四模块 v6 记录使用 `--legacy-v6 --review`。本版在 [C 入口](../../tools/llgo/testdata/chain/gate.c) 为每次调用留出两个真实的栈槽。首字保存受管对象地址，第二字保存一个应当回收的对象地址作为标量。每个活对象另有一个仅由它指向的子对象。四个受审 LLGo 处理函数继续只传标量，不持有根地址。此次只验证手工登记的原生桥接根，未生成或扫描通用 LLGo 栈图。

[影子根登记](../../kernel/arch/src/leaf/chain/shadow.rs) 仅在同一启动核、唯一执行载体停在受信网关时生效。调度器的驻留栈借出九个双字对象的空间，复用 [非移动堆和精确标记清扫](../../runtime/go/src/heap.rs)。进入时核对栈槽对齐、实际 SP、栈上界和相邻帧次序。扫描按位图读取栈中的首字，受保护的分配标识仅用于核对结果。每次进入必须回收第二字所指的无根对象。每次处理都要核实所有祖先及子对象仍存活，包括 C 在第二份许可下继续执行时。正常返回清零当前栈槽，只回收本层的一对对象，再核对其他活动帧。

十九跳和九次 A 入口共产生 28 次入口扫描和 28 次处理扫描，24 次正常退出。最后四帧因 D 入口撤权无法正常返回。调度器确认旧栈已退出后直接取消四份登记，不再解引用旧栈。以空根集合清扫必须回收八个对象，旧分配标识全部失效，最终活对象和登记数均为零。保留完整 v5 结算与拒绝条件，新增 `CHAIN_STW entry=28 body=28 exit=24 retired=4 live=0`。

v6 沿用 v5 的隔离构建并加入 `c5a78f1` 的撤权改动和本次桥接根。三架构 ESP SHA-256 为 `da92ce131ab6ca2d9ee11310c53abdc4154bba5c62777389391e9779384223bd`，内核 FatELF 为 `ce0b8e0352f215dc734d42a2927a4d62fbde59650817f994bceaf950a63a67b2`。按 ARM64、RV64、AMD64 顺序，四个模块中 Go 处理函数、C 入口和网关的最大记录合计分别为 80、80、72 字节。该合计仍排除 Rust 适配器与中断栈。未验证多个执行载体的全局停顿协调、并发收集或保底进展。

### 去节表后的模块栈准入

四模块 v7 使用 [Step 机器码审核表](../../runtime/module/src/chain.rs) 第 1 版，限定 NewGen LLGo `36993b18d86e4b77221249972831fdeec2773038` 和 Clang、LLD、LLVM 工具 23.1.7。仅四模块诊断启用这组检查。常规 ELF 装载、普通媒体和自托管工具链不需满足这张表。编译器或桥接代码变更后须重新审核四个角色在所有目标上的最终指令，不允许在构建时自动更新摘要。

1. [构建脚本](../../tools/llgo/chain.sh) 保留带符号的 `audit.elf`、三函数的 `stack.txt`、`disassembly.txt` 和 `review.txt`，用 `llvm-strip --strip-sections` 生成送签的 `module.elf`。复验使用相同版本的 LLVM 工具，从保留的 ELF 再生成去节表文件、栈记录和反汇编，逐字节比对。原有的 LLGo 函数体审核、未解析调用拒绝和重定位边界检查不变。
2. [签名前检查](../../tools/xtask/src/chain.rs) 核对记录中的三个独立栈大小，同时检查原始和去节表两份 ELF。内核对签名、角色和机器号核验后，按目标角色检查物化后的段布局、相对入口、整张 RX 页摘要和初始全零的桥接状态页。判定无需静态符号、节表或模块自报的栈值。未知 ISA、错误入口、正文变化或缺失栈记录均失败。
3. 对审核表内的指令路径求和。ARM64 和 RV64 的链接寄存器保存在已计入的本地帧中。AMD64 最深路径依次调用 C 入口、Go 处理器和 C 网关，三条 `call` 另压入 24 字节返回地址。网关的 8 字节临时压栈也计入峰值，它会在尾跳进入 Rust 前弹出。以 AMD64 的 B 为例，编译器记录为 40、24、8 字节，峰值为 96 字节，而进入 Rust 之前直接回调和保留处理器的回调分别占 56、88 字节。
4. [无序言网关](../../kernel/arch/src/leaf/chain.rs) 在 Rust 分配局部栈之前将 SP 作为第五个 C ABI 参数传入。逐次核对调用前对齐、入口和退出回调、处理器初次检查、普通调用及已退栈的尾调用。每个 ISA 核对 105 次，包含 28 次入口、28 次处理、24 次正常退出和 25 次下游请求。下表是每层准入使用的本地上界。使用目标角色的值复测恰好满足和少一字节的诊断额度。

| ISA | A | B | C | D |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 80 | 80 | 80 | 80 |
| RV64 | 64 | 80 | 64 | 64 |
| AMD64 | 96 | 96 | 80 | 96 |

上述数值仅覆盖已审查的三函数本地路径。运行时采样发生在网关边界，峰值还包含进入边界前已释放的临时压栈。Rust 适配层和整链退出仍各预留 16 KiB，未证明异常和中断路径在内的 Rust 最坏栈上界。该实验不开放任意模块的同步入口。

v7 沿用四模块 v6 的隔离基线及 `3c8fc4f` 的桥接根，未引入后续 AMD64 Invoke 或 AP 启动变更。三架构 ESP SHA-256 为 `db1586352d1885598dd3cf8b5fefa8a80b1f472e34647e798be8bee6f7f7e4c9`，内核 FatELF 为 `42fba2c362f2371036bcbd36863940baba7ea2efafb1d95c41440e846ac5e5e9`。单独篡改审计 ELF、审核版本、反汇编或栈记录的副本均被拒绝。

### 同核独占竞争与重试

四模块 v8 保留 v7 的模块审核。复核旧报告时使用 `--legacy-v7 --review`。启动顺序仍为先完成叶诊断，再启动其余 CPU。这里只测单 CPU 上两个执行期重叠的 040A 线程，不涉及 AP 同时执行。

[竞争者](../../kernel/arch/src/leaf/chain/rival.rs) A′ 使用同一签名目录中 A 的字节，重新装载、重定位和审核到 A 子区的另一半。两个临时页表根分别映射自己的 A 入口，A′ 只额外映射 B。两套保留区分别提供双侧保护栈、硬件 TLS 和 IPC 窗口。B 的 [0608 路由](../../kernel/core/src/carrier/call.rs) 仍然只有一份。启动管理者仅可为活跃的 B 登记一个独立的运行中调用者，核对线程、主体、空间、分区、CPU、会话和本地 H4 SEND。两个来源分别记录成功提交的序号，活跃帧按原始线程实例和序号配对。

| 当前许可 | 受控事件与实测要求 |
| --- | --- |
| A，5 | 在 C 的受控检查点耗尽 64 ms。A → B 与 B → C 两份许可仍有效，调度器暂存 B 接收端。 |
| A′，5 | 在自己的栈上调用签名 A，合法 SEND 到达已占用的 B，立即得到 BUSY。没有提交或副作用。退回后执行 0523。 |
| A，9 | 复核两份许可后从原中断返回，完成两次 C 入口，原调用返回 18。所有帧退出后再次执行 0523，先前的票据不能领取新结果。 |
| A′，9 | 以相同来源重试，成功进入 B 一次。B 使用外来 SEND 调用 C 被拒绝，返回 0，B 的副作用只有一次。移除调用者，关闭 H4，正常退出线程。 |
| A，13 | 继续执行环、派生别名环、容量归零、栈边界、下游失配及 D 入口撤权。逆序结算后排空。 |

[接续逻辑](../../kernel/arch/src/carrier/call.rs) 保留每个线程原来的墙钟期限。两个停驻点间只转交受保护的 B 接收端，不跟随另一个根中的栈指针。竞争者两次调用分别使用独立的桥接根扫描器，合计 12 次 ABI 采样，返回后均无活对象。原链仍为 105 次采样。三条路由合计提交 20 跳，包含 A′ 重试成功的一跳。拒绝路径直接返回，未进入队列或自动重放。尚未验证跨核竞争或通用多线程 STW。

v8 以 `f984744` 为隔离基线，包含 AMD64 新 Invoke 约定和 AP 启动代码。三架构诊断 ESP SHA-256 为 `e7bfcc6dbf6d7bf43b8c362b67e35851a86760e791dba440aed99565b18ddb82`，内核 FatELF 为 `fbeb0f3c7efa3a12e018277c55f6d3df8705a4f5dd77aaa44592cfb7ced0efff`。

普通 UEFI、四模块和 Receive 诊断三套媒体逐架构核对了相同的内核。四模块三次启动中，A′ 首次许可的最大执行时间为 9.297 ms，重试许可为 7.005 ms，均为观测值。Receive 的独立回归曾在宿主同时编译时发生 ARM64 超时，主体 16388 扣账 89.07 ms，超过 64 ms 上限。保留失败日志，未扩大时间片。在同一 Receive ESP 上用 `taskset --cpu-list 47,53,58,65` 限定本次宿主进程亲和性后，ARM64、RV64、AMD64 的该主体分别扣账 14.89、12.73、14.46 ms。此记录不能确定首次超时的根因或排除重现。

## 后续接线

[040A 的核心机制](../../kernel/core/src/carrier.rs) 要求受保护的 `Host` 后端提供授权固定、独立 IPC 窗口、调度许可、特权现场激活和撤权排空。当前的 [Model](../../kernel/core/src/carrier/checks.rs) 用来测试状态转换。v5 独立验证了受控 040A 入口与硬件 TLS。v6 将同一挂起任务从已退出的 M1 接续到新的 M2。

[内核启动](../../kernel/arch/src/platform.rs) 的 `GLENDA:GO_RUNTIME_CHECK` 仍只表示 Rust 状态机自检通过。[常驻服务支持](../../runtime/go/leaf.rs) 仍使用受控网关与有限检查助手。Receive 诊断使用串行双载体与标量通道事件，未将通用协程调度引入常驻服务。推广前还需要按模块代次登记每个函数、帧图、全局根和回调，引入真实多载体所有权与等待结算，将所有存活引用纳入统一暂停、并发屏障和卸载协议。

| 设计向量 | 当前已验证范围与缺口 |
| --- | --- |
| G1 | 单个 Receive 的真实 IR、目标对象、最终符号及位图。尚无任意函数的模块级准入。 |
| G2、G3 | 两层帧、再挂起、另一任务进度、双栈 TLS 接续和原主体 Channel 结算。覆盖 M1 退出后 M2 继续运行，以及 M1 在受控停点保留凭据、M2 执行后由 M1 恢复结算。已测标量等待的回复早到与领取前取消。v13 另测原生载体的 0501 票据等待、唤醒和阻塞期撤权。v14 增加 0503 订阅、0702 查询和 0703 非阻塞等待。v15 增加 0703 有限阻塞、信号消费和撤权。v16 验证领取后退役挂起帧、任务槽复用和迟到回复丢弃。v17 在单核上验证标量多路接收、到期、取消和关闭后排空。尚缺 defer、LLGo 自动 select ABI、SMP 关闭竞争及中止接收者业务执行。 |
| G4 | 诊断路径已在真实影子根和挂起帧上完成固定容量堆回收。v18 验证单所有者增量标记、旧边与新边屏障、按类型复制和清零。尚缺通用复合类型、LLGo 自动屏障和真正并发的标记清扫。 |
| G5 | 单核诊断已验证局部暂停时的 Go 选线程和页、耗尽拒绝与恢复。v11 另验证策略线程独立计费及本期拒绝，v12 验证 0419 排空与共享票据。完整窗口、全系统 STW 和生产分配器尚未验收。 |
| G6 | 同次启动 16 轮装卸，检查页表高水位、整区清零、入口注销和旧代凭据。v19 在任务全部退出后分别保留 Receive 布局读者或回调，验证单类登记足以阻止退役。尚缺通用回调、并发类型读者及长期压力验证。 |
| G7 | 已测单载体即时、单次挂起和小堆全停顿。v20 实测八次反复挂起与十六项同时等待的延迟和吞吐。尚缺深链、更大规模等待、多载体调度及生产负载验收。 |
| G8 | v21 已测两个任务跨 M 的标量端点授权、复制、缓存淘汰、关闭和复用、外部空间拒绝。尚缺并发 GC 与完整对象类别。 |
| G9 | 两个签名实例使用真实 040A 线程和独占 0608 绑定单核分派。已测同槽四轮，包括早到结果、领取前取消和领取后由原发送端运行时结清迟到回复。尚缺跨核、同步交接、外部服务、原主体退出接管和重装对照。 |
| G10 | 四模块在 A 的 040A 线程上共用栈、TLS 和授权，经三个 0608 入口逐跳核对来源。已测 A 自身许可在 C 的无锁检查点耗尽后的续行。仍缺完整 G/M/P。 |
| G11 | 已测 C 内 IRQ、A 耗尽许可后的受控续行、活跃路由 BUSY 和 D 入口撤权后三层 UNKNOWN 逆序清理。已测原链载体在 C 桥接层逐层暂停及旧根退役。尚缺通用 LLGo 栈图、多载体 STW、取消、硬件故障和重装竞争。 |
| G12 | 已测固定 IR、去节表模块的独立审核、原链 105 次与竞争者 12 次 ABI 边界 SP 及逐角色额度界限。仍缺整条 Rust 栈上界及通用准入。 |
| G13 | 已测四层、退出后重入、环与别名环、下游失配及同核独占竞争。占用时拒绝，释放后同一竞争者成功进入一次。尚缺跨 CPU 同时竞争。 |
