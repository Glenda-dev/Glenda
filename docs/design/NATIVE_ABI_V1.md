# Glenda 原生应用 ABI v1.0

> **已冻结 · 2026-12-26**　入口和能力遵循 [Rust Verified Core v1.0，ABI 1](./RUST_VERIFIED_CORE_V1.md)。按 [IDL v1.0 修订 4](./IDL_V1.md) 定义四个库、八个协议和 42 个方法。本文规定可实现的约定。尚未交付内核、绑定或互操作测试结果。

首线程读取启动块，按名称取得类型化句柄。应用用句柄选择协议，把字节范围交给 Memory，把异步结果交给 Port，用 Execution 监督任务。应用无需理解下游端点、物理页或设备队列。运行库在本机通过 B2 调用，服务由既有 Go 服务包承担。文件、网络及设备共享相同的范围和完成规则。本版具体的文件 I/O 协议限于异步读。

| 需要实现的部分 | 规范位置 |
| --- | --- |
| 装载器、启动库 | [首线程](#首线程启动)、[启动块](#只读启动块)、[创建与退出](#执行实例) |
| 客户端及代理 | [封装](#b2-入口和下游的分界)、[两种交付](#b2-的两条交付路径)、[第一笔读](#同步缓冲和第一次读取)、[长期授权](#长期能力的交付与重试) |
| 服务和生成绑定 | [Memory](#memory-与-allocator)、[Execution](#执行实例)、[事件协议](#事件协议)、[异步文件](#异步文件) |
| 验收 | [领取与关闭](#port-的领取与关闭)、[兼容与验收](#兼容与验收) |

**适用范围。** 四种 64 位小端 ISA 共用同一份公开布局。单机预设每次选择一个 ISA，普通 RAM 路径不依赖共享来源、Portal、Unix 或 Linux Persona。这里固定位置变更时必须保留的可观察状态，跨 ISA 编译器、异构栈转换、集群共识和设备实机能力另行验收。应用 ABI 和核心 Invoke ABI 各自版本化。文中的十进制方法号属于具体 IDL 协议，四位核心方法号为十六进制。

## 首线程启动

首线程经[核心 0520](./RUST_VERIFIED_CORE_V1.md#L590) 建立在原生用户态，保持停止直到获准 0522。入口用户栈向下可写，SP 按 16 字节对齐，无隐含返回地址。本机入口桩在调用任何子程序或陷入之前保存四个参数。

| 参数 | x86-64 | AArch64 | RV64 | LoongArch64 | 含义 |
| --- | --- | --- | --- | --- | --- |
| B0 | RDI | X0 | a0 | a0 | 当前程序映像只读启动块的首字节 |
| B1 | RSI | X1 | a1 | a1 | 有效字节数，不含页尾补齐 |
| B2 | RDX | X2 | a2 | a2 | 已安装且只用于本机原生入口的代理 SEND 句柄 |
| B3 | RCX | X3 | a3 | a3 | 当前系统线程的 RX 窗口基址 |

按[核心 §5](./RUST_VERIFIED_CORE_V1.md#L279)从 B3 验证 RingState，核对当前机器、版本、长度、代次和 rx_va，读 RX+40 的 tx_va。StartInfo 在 RX+256，当前完成通知以 RingState 为准。普通用户的 admin、boot_count 和 invoke_va 均为零。B2 的绑定按真实进程、当前线程主体和执行代次建立，不信任启动块中自报的身份。代理入口建立与业务授权分开。

**线程与恢复。** 进程首次进入时建立参数、环境与具名资源视图并运行初始化。新线程重新取得本机窗口和自己的 TLS，不重建进程资源。跨 ISA 恢复保留应用已观察的 TLS 地址、启动块地址与可见数据，刷新本机 H 和入口，在已验证的等价点继续。切换前由源线程结清本机 IPC 与借用。独立服务工作按其自身对象、授权和结果寿命延续。不得重新执行构造函数或用旧启动块恢复已撤销的句柄。

## 只读启动块

从 B0 起按下列顺序读。B0 按 8 字节对齐，64 ≤ B1 ≤ 2³²−1。多字节字段均为小端。先核对只读、不可执行、无可写别名的有效映射，再按 B1 校验整个布局。映射尾部补零不属于有效内容。启动者按策略限制内存和项数，任何加法或乘法越界都拒绝创建。

| 偏移 | 类型 | 名称 | 含义 |
| ---: | --- | --- | --- |
| 0 | u8[4] | magic | ASCII GNA1 |
| 4 | u32 | reserved | 0 |
| 8 | u64 | client_epoch | 已登记的非零客户端实例代次 |
| 16 | u64 | map_base | 本执行实例受管映射区基址 |
| 24 | u64 | heap_handle | 初始堆的非零逻辑范围句柄 |
| 32 | u64 | heap_base | 预映射可用堆首地址 |
| 40 | u64 | heap_bytes | 已授权堆字节数，非零 |
| 48 | u32 | argc | 参数项数 |
| 52 | u32 | envc | 环境项数 |
| 56 | u32 | capc | 具名能力项数 |
| 60 | u32 | reserved_tail | 0 |

**四段连续布局。** `Str` 为 u32 相对 B0 的偏移和 u32 字节长度。参数从 64 起，每项一个 Str。环境紧接参数，每项为键和值两个 Str。具名能力紧接环境，每项依次为名称 Str、协议全名 Str、应用句柄 u64。字符串区从 `64 + 8×argc + 16×envc + 24×capc` 开始，到 B1 为止。各 Str 必须在该区内，字节中不得含 NUL，尾随的一个 NUL 也在有效区内且不计入长度。三张表都空时仅需 64 B。

- 参数保序，允许空项。参数和环境值允许任意非 NUL 字节，库另提供可失败的 UTF-8 视图。环境名非空，另禁等号。环境默认空，提交时形成显式选取的唯一快照。适配需要可写 argv 的入口时由运行库复制。
- 能力名为一个或多个 ASCII 字母、数字、点、短横线或下划线。协议全名采用 `库名.协议名@主.次.补丁`，按 [IDL §1](./IDL_V1.md#L5) 精确匹配。名称在各自表中按字节区分大小写，表内重复则拒绝创建。标准流和业务会话按名称显式传入，无预留应用句柄号，环境值不授予权限。
- 显式交付的每项都须在启动前成功。程序自行判定能否缺少未指定项。启动块保留到本程序映像结束或替换。环境修改和授权变化只更新当前状态，旧快照不能复活已关闭的资源。不要把需要早期抹除的值放入初始环境。

**首次调用。** 管理者在执行实例开放前登记 client_epoch。薄库在实例内共享单调、不回绕的非零序号源，按 [IDL §3](./IDL_V1.md#L93) 拼成 16 B 操作标识。重试用原标识，序号耗尽停止新提交，不能就地归零。同一实例的多个运行库和线程不能从同一序号各自开始。只读头不保存可变计数。map_base 加 View.position 得到本机映射地址，按已认证窗口校验范围和溢出。该地址不充当服务凭据。

**最小运行库。** 栈、初始堆、TLS 和本机 IPC 窗口由启动者准备。内存扩展、创建线程、实时时间、可迁移计时域和定时器需要相应的显式能力。缺少时由运行库拒绝或降级。普通线程持 StartInfo.space 的 Q 权，通过 [0407](./RUST_VERIFIED_CORE_V1.md#L401) 读取本机单调纳秒。应用和本机 IPC 截止共用它。跨机仅传扣除已知耗时的剩余预算，不复用源端的绝对时刻，重试不重置期限。

## B2 入口和下游的分界

应用通过当前系统线程的 B2 发送能力发起服务请求。B2 识别唯一的原生外层封装。代理按受保护的调用主体查进程实例，再用进程内句柄选出已授权的协议、版本、方法集、范围和绑定代次，最后解释该协议内的 serviceOp。应用不能提供替代主体或原始 H。两个进程的 42 可以指向不同对象。同一进程在不同节点上的 42 必须保留原对象和授权来源。

**两次校验。** 核心只决定本机消息投递资格。代理核对实际主体与会话权限交集，用本跳已获准的真实会话构造下游请求。提供者按 [IDL §4](./IDL_V1.md#L95) 核对目标会话和业务状态。带用户上下文的服务必须从可信绑定取得原进程和地址空间，不能把转发代理当作原任务。固定入口可按进程或会话分片，本机命中不能要求逐次查询全机 resource 或成员目录。单机无须启动 Portal。远程需要时才走 Portal。

**请求形状。** 多字节数值一律定宽小端，不按语言对象布局传输。serviceOp 仍在 SQE 的方法字段。B2 首跳的普通请求禁止携带核心附件，附件计数、描述符登记和偏移均为零。入口根据会话和冻结的方法签名选择唯一的编码，拒绝缺字段、截断、额外字节和不符的附件。

| 顺序 | 字节数 | 内容 |
| --- | ---: | --- |
| 1 | 8 | 已安装的非零应用句柄 |
| 2 | 0 或 16 | grant 或 deduplicated 方法的操作身份，两者同时存在时仅一份 |
| 3 | 按签名 | IDL 普通值依声明顺序紧密编码，跳过缓冲附件 |
| 4 | 每段 16 | 各同步缓冲按声明顺序写入 Memory 逻辑句柄和相对字节偏移，各 u64。非零长度取前置 u32 参数，in 或 out 决定方向 |

令 P 为第 3、4 项合计，头长 H 为 8 或 24。H + P ≤ 64 时只允许内联。H + P > 64 时只允许间接编码，首跳为同一头加一个 16 字节的参数块引用，块内只有第 3、4 项。长度 P 由签名计算，不含头，不接受递归间接。仍受后端值区和附件数量的独立上限约束。超长机制不能把后端无法表达的方法变成合法 IDL。

## B2 的两条交付路径

本版 B2 使用普通 SQ 与合格的 Call。未协商的 Short 不参与首跳。普通请求使用[核心 §8](./RUST_VERIFIED_CORE_V1.md#L490)的 0510、0601、0602 和 0511。提交线程只交回已保存的 CQ 前缀。服务依据 Receive 中的 sourcePrincipal、sourcePartition 和受保护标签解析受管绑定，不能假设普通 Receive 具有 CallRecord 的所有字段。无法从受信记录确定目标地址空间或调用身份时拒绝。只能重试明确未受理的后缀。

**Call。** 接收端以 0608 绑定 CSpace，核实特性位 8，用 0615 等待。符合 [IDL §5](./IDL_V1.md#L110) 的方法可走 [060F](./RUST_VERIFIED_CORE_V1.md#L1105)。arg0 固定为应用句柄，剩余至多两个整数类参数按声明次序占字，按有无符号扩展，空位写零。无附件、参数块、长期结果、操作标识或显式传输截止，结果只占 business 和 value。按受保护的 CallRecord 识别直接调用者与绑定代次。代理在两条路径上执行同一份方法与权限检查。服务间的内核 Direct Call 不向应用开放。

- 没有合格等待者的 060F 返回未接纳 AGAIN。只有普通通路能保留所需身份和语义时才可改走 SQ。没有特性位 8 的组合仅可运行普通通路，不能宣称已通过本版 Call 验收。业务失败、超时或结果未知不能触发重发。0615 因普通待办返回 AGAIN 时先复查 0601，禁止越过队首。
- 已接纳后即使先返回 PENDING、callID、2，原线程也只用 0517 领取，0518 只请求取消。原回复权仅结算一次。不得把 callID 当作 Port 操作号或管理票据。Short 与 Call 共用一格，B2 不依靠 Short 推进。

**为什么有附件预留。** 合规的应用封装不带核心附件。0608 绑定后，核心仍可能接纳带附件的 SQE。0601 在整组无法安装时保留队首并返回 NO_RESOURCE，此时代理还看不到可用于拒绝的回复权。只检查应用格式无法解决这个问题。

1. 启用绑定、扩大可发送来源或降低接收配额前，核定该入口可被核心接纳的最坏单组。上限为 64 项，其中能力至多 16 项。逐项计入接收槽、借用记录、借用字节、回复和归还所需资源。字节上界来自实际可到达的授权和硬性配额，覆盖可重复的只读范围。不能用 64 个描述符的存储长度代替借用量。
2. 保留至少能取出并拒绝这一组的余量及执行预算，按单件 0601 也能前进。尚在清理的拒绝不得重复算作空余。无法给出可负担的上界时，先缩小可达来源或隔离入口，否则拒绝新绑定或变更。普通业务不得耗尽这份预留。
3. 发现附件数量非零，接收者不映射、不转借、不执行业务，按编码错误回复并整组归还。0602 已受理且清理待定时只跟踪原票据。下一笔不借用尚未释放的槽位。受阻时仍给清理和核对保留执行机会。
4. 运行库在普通提交前限流，优先回收 CQ 收据。若所有剩余工作都在等待控制调用，须保留足够发起控制的本机提交和完成额度，不能让尚未产生任何收据的阻塞工作吃完它。代理和 event 分别为取件、确认、取消、结果投递与归还保留记录和处理预算。端点满时先取出队首并拒绝尚未业务受理的新工作，再重试未入队的控制请求。不得依赖 Call 抢占顺序，也不承诺断链、硬件不排空或不合作者自身的有界完成时间。

## 同步缓冲和第一次读取

**启动时准备。** 创建方按启动块说明映射初始堆。代理与 memory 在受管表中绑定该进程、地址空间实例、堆中的有效区间、读写方向和代次，再把专用逻辑句柄交给运行库。它只允许引用已获准的内容，不给予扩堆、页表控制、重新委派或设备登记权限。空的具名资源目录不妨碍最小自举，未获准的服务仍不可调用。

**下游的实际资源。** 若后端使用 SQ 附件，每个负责构造它的本机服务承载线程都要先取得独立、常驻、普通可缓存、可写的描述符页，持有必要的 Frame.R/MAP，按[核心 §8.2](./RUST_VERIFIED_CORE_V1.md#L532)用 0513 在本线程及 epoch 登记。提供实际数据帧的一方须具有 GIVE/MAP 和方向所需的 R 或 W。TX/RX、临时借来的 H、普通应用句柄不能当作这些凭据。按 0514 注销时须等待在途快照退出，已接纳请求保留独立副本。服务不能借一次优先路径跳过这些准备。

**首次读取 4 KiB。** 令文件句柄为 42，初始堆逻辑句柄为 7，读取文件偏移 8192，目标为该堆偏移 256 处的 4096 字节。按 [File.read 样例](./IDL_V1.md#L66)，方法号为 1。B2 正文为 8 + 8 + 4 + 16 = 36 B，核心附件数为零。代理核对目标范围 [256,4352) 可写且属于本次进程。下游只含 12 B 值和一个获准的 out 附件。若临时输出不能整页独立授权，可先读到专用缓冲，只向已核准的目的范围交付真实前缀。发生短读时尾部不变。禁止把中转说成严格零拷贝。

**快照。** 先核验应用句柄、方向、有效代次与边界，以 length ≤ viewLength − offset 防止回绕，检查 offset ≤ viewLength 在前。参数块本身必须可读。对固定参数与全部引用取一次有界的受控快照，对该快照进行完整校验，不信任复制时用户保持不变。不得在验权后重读可变的引用、路径或长度。拒绝参数块与可写目标重叠，以及含写的冲突别名。数据访问须固定真实后备或取得满足方法语义的稳定副本。撤销与重映射相遇时重新核验，不能写回同址的新对象。下游能直接借用时仍按原有限期规则归还。要求严格零拷贝而无法满足时，在发生业务副作用前拒绝。

**间接算例。** Memory.16 restore 含一个 u64 与两个 u32，另有一个输入和一个输出缓冲。P=16+2×16=48，H=24，总长 72。首跳固定 40 B，24 B 头仅出现一次，引用指向 48 B 只读参数。下游恢复为 16 B 操作身份、16 B 普通参数和两个缓冲附件。该方法不能选择寄存器快路径。

## 长期能力的交付与重试

1. 薄库在提交之前取得[操作标识](./IDL_V1.md#L93)。代理与 resource 建立同一份交接记录，绑定原调用进程实例、目标代理实例、协议、方法、规范化输入和权利上限。提交身份与凭据分开。
2. 下游服务按 [IDL §6](./IDL_V1.md#L135) 准备未激活会话，普通成功回复只含 16 B 操作标识回显。管理者核对来源 GIVE、目标 CREATE 和分区导入，跨分区先经 0404，再通过 0403 在已选的受管代理 CSpace 安装缩权的 SEND。服务不得自行指定接收空间。原生客户不会获得真实服务的直达 H。
3. 代理确认安装，复核接收者仍有效且父授权未撤销，才为应用发布 64 位逻辑句柄。B2 外层成功回复为 business=0、value=该句柄、length=0。后端 D87 的回显与应用层的结果不共用一个回复权。它们属于两笔 IPC。每笔只结算一次。
4. 下游回复、安装确认或 B2 返回丢失，都按同一操作号核对原阶段。安装事实不明时先封闭可能已生效的独立分支，不能再次盲装。已激活则返回同一逻辑结果，已经关闭或撤销则报告原状态，不重新安装。未核实时不重做 open、create 或文件截断。仍无结论时报告 UNKNOWN。待交付引用在目标退出或交付失败后封闭并排空。单个等待线程退出不等于共享会话退出。
5. 关闭应用句柄只结束本引用。分支撤销按授权关系传播，迁移只改变位置。旧句柄值在该进程实例中不能指向新授权。代理切换前必须移交仍可重查的交付记录，保留原方法的重试边界。

## 身份、错误与重查

**选择项。** 后文列出的 u64 逻辑句柄只在应用封装及其已认证的会话内选取资源。代理在发往服务前核对全部选择项，以该跳受权的上下文索引替换。下游用实际代理会话、受保护绑定和相应操作身份核对这次安排。跨进程转授权需独立来源，不能把数值解码成真实 H，也不把原进程整数当成服务的授权。B2 v1 不接收裸的 borrow client 或 borrow cap。内部需要附件的绑定另用独立获准的来源，受借 H 不得转发。普通异步读取的 memory 与 port 分别选择有目标写入权限的 Memory 和有登记资格的 Port。转换保留原方法的字节数。可复用已经核验的绑定，不能靠猜测编号取得授权。批量、登记和直接交付不改变这些条件。

**错误层次。** 先看是否接纳该跳，再看核心终局。只有 OK 才能读 business。0 成功，正数查协议错误，−1 到 −5 分别为未知方法、无权、编码或附件非法、不兼容、交接失败。错误的 value、length 与尾部均清零。单一整数、枚举、bool 走 value，结构走紧密编码的 payload，空返回仍确认一次。grant 的外层转换见上节。协议不明或结果丢失不能推导未执行。不可恢复的结果按 UNKNOWN 处理。

**一次操作与多次尝试。** 先生成操作身份。代理把同号同方法的再次请求作为原记录查询，校验实际进程实例、协议版本、目标、方法、规范化参数和受控输入快照。数据范围与授权仍须有效，取件结果允许换用同等容量且重新获权的输出。非等价的同号请求拒绝。活跃操作、隔离责任和未确认批次不得为新业务腾空。去重提交必须让效果与记录同生效或有等价的受权核对途径。普通无标记操作不自动重放。

**有界保留。** 不再需要的终局可以回收。创建目标、Port 和处理服务分别在其受权会话内保留能判定旧号不可执行的依据，包括尚未解决的空洞。可推进拒绝旧号的下界，未查清的旧号只能报 UNKNOWN，不能因记录消失新开业务。序号来自多线程时不能将最大已见值当作所有较小序号均已完成。查活跃及已领取记录优先于拒绝下界。无法区别新旧时停止新接纳。原会话关停后，受权的旧请求只能核对旧结果，不能再使用该会话发起新操作。已知未受理的尝试可以在排除旧投递后另发新号。已明确受理或结果不明的工作不能靠换号重做。

## Memory 与 Allocator

`glenda.memory@1.0.0` 沿用同一个 Memory 对象。分配和接收用 Allocator。普通程序的基线只有 Allocator.1 和 Memory.1–7。本地切片为原句柄加偏移和长度，不发消息。长期交付给另一主体时，子视图的起点变为偏移 0。

```text
library glenda.memory@1.0.0

struct Span { offset u64, length u64 }
struct Info { length u64, layout u64, granule u64, features u64 }
struct View { mapping u64, position u64, length u64, layout u64 }
struct Offer { issuer u64, serial u64 }
struct Binding { slot u64, generation u64 }
enum Purpose { General = 1, IoPool = 2, Shared = 3 }
enum Access { ReadOnly = 1, ReadWrite = 2 }
enum Outcome { Done = 1, Conflict = 2, Busy = 3, Shortage = 4, Isolated = 5 }
struct Report { outcome Outcome, detail u32, layout u64, extent Span, missing u64 }
error MemoryError { Invalid = 1, Denied = 2, Stale = 3, Unsupported = 4,
                    Exhausted = 5, Closed = 6, Fault = 7, InUse = 8 }

protocol Allocator {
    1 create(length u64, alignment u64, purpose Purpose) -> grant client<Memory, data> ! MemoryError
    2 accept_read(offer Offer) -> grant client<Memory, reader> ! MemoryError
    3 accept_write(offer Offer) -> grant client<Memory, data> ! MemoryError
}

protocol Memory {
    1 info() -> Info ! MemoryError [idempotent]
    2 read(offset u64, count u32, dst out bytes[count]) -> u32 ! MemoryError
    3 write(offset u64, count u32, src in bytes[count]) -> u32 ! MemoryError
    4 map_read(span Span, layout u64) -> View ! MemoryError [deduplicated]
    5 map_write(span Span, layout u64) -> View ! MemoryError [deduplicated]
    6 unmap(mapping u64, layout u64) -> () ! MemoryError [deduplicated]
    7 close() -> () ! MemoryError [deduplicated]
    8 offer(span Span, layout u64, target u64, access Access) -> Offer ! MemoryError [deduplicated]
    9 withdraw(offer Offer) -> () ! MemoryError [deduplicated]
    10 bind_source(span Span, layout u64, route u64) -> Binding ! MemoryError [deduplicated]
    11 bind_target(span Span, layout u64, route u64) -> Binding ! MemoryError [deduplicated]
    12 unbind(binding Binding) -> () ! MemoryError [deduplicated]
    13 inspect(span Span, layout u64, participant u64) -> Report ! MemoryError [idempotent]
    14 suspend_view(mapping u64, layout u64) -> Report ! MemoryError [deduplicated]
    15 rearrange(span Span, layout u64, participant u64) -> Report ! MemoryError [deduplicated]
    16 restore(layout u64, input_size u32, items in bytes[input_size],
               output_size u32, results out bytes[output_size]) -> u32 ! MemoryError [deduplicated]
}

rights Allocator.allocate = { create }
rights Allocator.receive = { accept_read, accept_write }
rights Memory.reader = { info, read, map_read, unmap, close }
rights Memory.data = { info, read, write, map_read, map_write, unmap, close }
rights Memory.delegate = { info, offer, withdraw, close }
rights Memory.layout = { info, inspect, rearrange, close }
rights Memory.restore_views = { info, suspend_view, restore, close }
rights Memory.source_pool = { info, bind_source, unbind, close }
rights Memory.target_pool = { info, bind_target, unbind, close }
```

| 组别 | 方法 | B2 请求字节 | 成功结果与检查 |
| --- | --- | --- | --- |
| 基线 | Allocator.1 | 44 | 受权预算域内创建非空 Memory。alignment 是受支持的 2 的幂。首次可见内容已清零。IoPool 不隐含固定，Shared 需要核验过的来源。仅交付 data |
| 基线 | Memory.1 | 8 | Info 32 B。length 是视图长度，layout 是非零布局代次，granule 是独立隔离粒度的字节数 |
| 基线 | Memory.2、3 | 36 | 显式复制。read 向目标写，write 从源读。value 为实际前缀字节数，不超过 count。零长由库本地完成。不得自动重放 |
| 基线 | Memory.4、5 | 48 | View 32 B。对本实例的受管窗口建立只读或读写映射，均不可执行。mapping 是本地址空间内不复用的非零标识。position 相对 map_base，length 为获准长度 |
| 基线 | Memory.6、7 | 40、24 | unmap 整项移除并等待失效。close 关闭这份引用，不能取消独立分支。若尚有未交接责任则返回 InUse，不丢失清理入口 |
| 授权 | Memory.8、9 | 60、40 | offer 返回 Offer 16 B，绑定接收实例、范围、读写上限、父分支和有效期。withdraw 封闭指定分支和派生，确认排空后成功 |
| 授权 | Allocator.2、3 | 40 | 核验接收实例、分区导入和一次性 Offer。只读不得升为读写。按 D87 交付 reader 或 data。receive 不含分配权 |
| 登记 | Memory.10、11、12 | 56、56、40 | 前两项返回 Binding 16 B。source 允许提供者读，target 允许提供者写。解绑先禁新用，再排空。旧代不得复活 |
| 管理 | Memory.13、14、15 | 40、40、56 | Report 40 B。检查、封闭映射和重排分别执行，检查不预留资源。重排后继续封闭 |
| 管理 | Memory.16 | 40，间接 | 恢复一个受管空间的映射，value 为输出有效字节数。授权逐项复核，禁止恢复旧 DMA 和远端访问凭据 |

**授权判定。** 先按真实来源和可转授权上限核验方法，再核验当前支持情况。无权不泄漏后备信息。delegate 不授予数据读写，layout 不授予恢复，restore_views 不扩展当前映射权。source_pool、target_pool 与数据权分别授予。管理会话由 resource 单独交付，不能由 create 返回的 data 自行提升。target、participant 和 route 分别是经认证会话核准的接收者、参与者配置和服务路线。不得用裸 PID 或任意 H 替代。

**能力提示。** Info.features 的位 0–5 依次表示可映射、可作缓冲源、可作缓冲目标、可登记、可长期交付和可管理布局。其余位发送为零，接收方忽略未知提示。只报告允许公开的后备能力。每次使用仍须核验权限、代次与冲突。返回 View 前校验对齐、范围、地址规范性和全部相关别名，保留原对象的可观察地址。不能隔离同页无关内容就拒绝直接映射。

**错误与报告。** Invalid 表示参数非法或越界，Denied 表示对象权限不足，Stale 表示引用或布局代次已失效，Unsupported 表示后备不支持，Exhausted 表示额度或资源不足，Closed 表示会话关闭，Fault 表示访问失败，InUse 表示仍有冲突。管理方法可正常返回 Report。只有 Done 表示已满足目标，其他结果依次对应布局冲突、占用、额度不足和已隔离。detail 在本版为零，layout 为当前可披露的版本，extent 仅给出有权获知的首个相关范围，missing 为所缺字节数，无法按字节表达的资源用 Exhausted。未用字段为零。

**重排。** 共同隔离粒度按实际参与者协商。布局不兼容先返回冲突范围，不能在加入、映射或 I/O 中偷偷重排。调用者要有覆盖实际影响区间的布局权。允许保留封闭映射和虚拟地址，须已排空 CPU、借用、固定、设备和远端访问。仍忙立即报告。由 Memory 预算域负担新旧后备并存的峰值。备齐后一次提交，失败保留旧布局，提交不明则保持封闭并重查。成功推进布局代次，重排后仅能显式恢复。各批独立提交。

**恢复。** 1 ≤ k ≤ 64。items 为 k 个不同的映射号 u64。results 每项按原顺序返回映射号 u64、状态 u32 和留零 u32。状态 0 为成功，其余用 MemoryError 编号。input_size=8k，output_size=16k。先核验整体编码、别名、输入快照和输出容量。再逐项核验保留的映射身份、目标空间、当前布局、当前授权与冲突。个别撤权不阻止其他项成功。正常结果长度 16k。原批重查只返回既有事实，不再次放开映射。

**固定和登记。** 固定额度按实际后备页在所属预算域去重，最后一次解除才退账。外域使用另需所有者授予的上限，按该使用方仍持有的页并集计算，不预扣保障。收紧时阻止超额新增，已有工作排空前照实计费。映射与注册资源各归实际使用域。可信设备只有获准访问整个专用池时才能保有整池访问。应用接收的范围必须已从所有冲突访问中排除。

## 执行实例

```text
library glenda.execution@1.0.0

enum Phase { Paused = 1, Running = 2, Stopping = 3, Exited = 4 }
struct State { phase Phase, started bool, exit_code u64 }
error ExecutionError { Invalid = 1, Denied = 2, Stale = 3, Unsupported = 4,
                       Exhausted = 5, Closed = 6, BadImage = 7, Conflict = 8 }

protocol Image {
    1 create(size u32, launch in bytes[size]) -> grant client<Execution, creator> ! ExecutionError
}
protocol Execution {
    1 start() -> () ! ExecutionError [deduplicated]
    2 status() -> State ! ExecutionError [idempotent]
    3 stop(code u64) -> () ! ExecutionError [deduplicated]
    4 close() -> () ! ExecutionError [deduplicated]
}
rights Image.launch = { create }
rights Execution.creator = { start, status, close }
rights Execution.observer = { status, close }
rights Execution.supervisor = { status, stop, close }
```

| 方法 | B2 请求字节 | 结果与行为 |
| --- | ---: | --- |
| Image.1 | 44 | 校验有权执行的映像、预算和启动输入，交付一个暂停的 Execution。父进程默认只获得 creator |
| Execution.1 | 24 | 暂停到运行的唯一一次提交。重复原请求返回原记录。其他启动请求不能再次进入映像 |
| Execution.2 | 8 | 返回 13 B 的 State。started 只表示已提交过启动。仅 Exited 的 exit_code 有效，其余状态写零 |
| Execution.3 | 32 | 只有该工作组的外部监督者可用。停止生效后阻止新线程和执行许可，进入 Stopping。核实旧执行权全部退出后发布 Exited 及 code |
| Execution.4 | 24 | 关闭该执行引用，不停止任务。监督关系独立保留 |

**创建输入。** 启动库把一个只读输入交给 Image.create。size 为精确字节数，至少 16。头部依次为 argc、envc、capc、method_count，均为 u32。随后是与启动块相同的参数表和环境表、每项 24 B 的授权表、method_count 个 u32 方法号和字符串区。此处 Str 相对输入首字节。授权项按顺序为子名称 Str、来源应用句柄 u64、首个方法下标 u32、方法数 u32。下标从零开始，各项按表序连续划分方法数组。每项至少一个方法，项内严格递增。无能力时 method_count 为零。空输入用 16 个零字节表示。零长度附件不能表示空表。

代理对启动输入取一次受控快照。来源句柄只在创建者实例中解释。按来源绑定取得协议全名，逐项检查转授权资格、分区导入和可交付的方法子集。不得把父进程的句柄整数、管理者权限、设备登记或工作组控制权当成可转交的依据。拒绝多出的方法，不静默缩小显式请求。仅传递的方法权不包含转授资格，不允许由接收方凭集合名称自动扩权。经受权管理通路为子进程生成独立的逻辑句柄、客户端代次和受限会话。输入内没有子进程地址、真实 SEND 或自选管理空间。后端只用代理已核验的本次交付上下文。

**发布顺序。** 选择可执行切片，按实例配置准备预算、工作组、用户栈、初始堆、TLS、受管映射区和启动块。在用户 CSpace 安装 B2 的 SEND，再按 0520 在停止状态建立线程，以核心产生的实际主体完成绑定。核实全部显式交付成功后按 D87 返回创建结果。失败时收回本次新分支和预留，保留原始独立授权。start 再核对有效性，按 [0522](./RUST_VERIFIED_CORE_V1.md#L592) 只发布一次可运行事实。程序自行查找未指定的资源。服务激活由 system 复用此创建路径，发布首个匹配且可用的端点才算就绪。类型化业务输入和结果走具名 IDL 会话。

**终止。** 新实例默认加入创建者的工作组。后台服务交由长寿监督者。即使创建者兼任监督者，停止仍需另授 supervisor。组结束时监督者按策略处理未启动和运行中实例。优雅停服属于业务协议。线程自身可用 [0526](./RUST_VERIFIED_CORE_V1.md#L596) 退出。自然结束取最后一个逻辑线程的 u64 退出码。线程加入、最后退出和外部停止须串行判定。停止先提交则以监督者的 code 为准，结束先提交则拒绝后来的停止。实例不能复活。外部副作用、设备排空和退出码分别判定。Execution.status 为直接查询，异步观察走 Port.observe。

Invalid、Denied、Stale、Unsupported、Exhausted 和 Closed 分别表示输入非法、无权、旧引用、不支持、资源不足和已关闭。BadImage 表示映像或切片无法执行。Conflict 表示与现有生命周期状态冲突。

## 事件协议

```text
library glenda.event@1.0.0

struct OpId { client_epoch u64, serial u64 }
struct Batch { claim u64, count u32, flags u32 }
struct Event { operation OpId, label u64, kind u16, flags u16,
               outcome i32, value u64, reference u64 }
struct Single { batch Batch, item Event }
enum Receipt { Preparing = 1, Accepted = 2, Settled = 3,
               Acknowledged = 4, Rejected = 5, Discarded = 6 }
error PortError { Invalid = 1, Denied = 2, Stale = 3, Unsupported = 4,
                  Exhausted = 5, Closed = 6, Empty = 7, Timeout = 8,
                  Full = 9, Conflict = 10, Finished = 11 }

protocol PortFactory {
    1 create(capacity u32) -> grant client<Port, owner> ! PortError
}
protocol Port {
    1 take_one(previous u64, until u64, capacity u32, options u32) -> Single ! PortError [deduplicated]
    2 take_batch(previous u64, until u64, capacity u32, options u32,
                 dst out bytes[capacity]) -> Batch ! PortError [deduplicated]
    3 ack(claim u64) -> () ! PortError [idempotent]
    4 wait_capacity(until u64) -> () ! PortError [idempotent]
    5 observe(target u64, mask u64, label u64, previous u64) -> () ! PortError [deduplicated]
    6 cancel(operation OpId) -> () ! PortError [idempotent]
    7 query(operation OpId) -> Receipt ! PortError [idempotent]
    8 shutdown() -> () ! PortError [idempotent]
    9 close() -> () ! PortError [deduplicated]
    10 complete(item Event) -> () ! PortError [idempotent]
}
rights PortFactory.allocate = { create }
rights Port.owner = { take_one, take_batch, ack, wait_capacity, observe, cancel, query, shutdown, close }
rights Port.register = { wait_capacity, observe, cancel, query, close }
rights Port.consume = { take_one, take_batch, ack, close }
rights Port.manage = { cancel, query, shutdown, close }
rights Port.provider = { complete }
```

| 方法 | B2 请求字节 | 受理与结果 |
| --- | ---: | --- |
| PortFactory.1 | 28 | capacity 是非零事件数，建有界队列并交付 owner。不得授予 provider |
| Port.1、2 | 48、64 | options=0。返回 Single 或 Batch，见下节。previous 指定同一领取会话上一批的确认号 |
| Port.3 | 16 | 确认完整批次，须匹配会话和领取代次。相同有效确认幂等，不释放下一批。满足资格时可用 Call |
| Port.4 | 16 | 等待有空位，空结果只提示重试，醒来不锁定容量。可立即试或按 until 阻塞 |
| Port.5 | 56 | 登记一次性观察。target 选当前进程已绑定的对象，mask 是该协议定义的非零观察条件，label 原样回传。previous 非零时顺带确认旧批次并登记新观察 |
| Port.6、7 | 24 | 输入为原业务的 OpId。cancel 仅登记停止意愿。query 返回收据阶段，不拿走事件，不交付数据。二者均不新占结果位 |
| Port.8、9 | 8、24 | shutdown 进入管理关闭，close 仅结束这一份引用。不能仅凭 close 推断再无领取者 |
| Port.10 | 后端 48 | 只开放给已核验的提供者。按原预留提交唯一终局。没有应用侧 B2 调用资格 |

**权限。** 发起业务须获该 Port 的登记资格，按 observe 方法权核对。登记任一观察还要核对目标协议允许的状态读取权。领取者能确认自己的批次。带 previous 的新观察同时需要确认那批的资格。对 cancel 和 query，除对应的方法权还须是原登记实例或取得该 Port 的管理范围。缩权限于真实的原始授权分支，不能由相同方法掩码冒充管理者。每笔 complete 的受权提供者、目标、操作号和允许的事件形状在预留时确定，后端用该受控绑定逐项核对。可重用传输会话，不为每笔建立公开对象。相同终局重投仅核对原记录，拒绝不同结果和越权元数据。

**观察。** 提供者在与状态变更互斥的步骤中登记并复查当前状态，也可用版本与重查提供同等保证。已命中立即完成，否则只在首次命中、授权终止或取消中结算一次。再次关注须新登记。Execution 需要 status 权，mask=1 观察启动，2 观察退出，每次任选一项。启动已经发生时即使命令已结束也能观察该事实，从未启动就终止则启动观察按 −15 结算。退出事件保留完整 u64。没有定义可观察掩码的目标返回 Unsupported。增加网络和设备条件要由各目标协议定义掩码及对应方法权，不能以普通 SEND 代替。

**控制语义。** until 用 0407 的本机单调纳秒。0 只尝试，全一为无限，其他值为绝对截止。普通 Take 和容量等待的期限不改变已登记的业务。previous 先验权再幂等确认，其后取件超时或续订失败时，仍可单独 ack 核对前批。取件请求标识与被领取操作标识分开。原标识重试要匹配规范化请求，不能再取下一批。

**收据。** Preparing 仍在准备，Accepted 已受理，Settled 已有终局且待领或待确认，Acknowledged 已确认，Rejected 明确未受理，Discarded 按关闭规则放弃交付。只报告可核对的事实。不可核实的旧号走 UNKNOWN，不能用一次未命中推导安全重发。业务取消、超时、成功和部分进度按原操作竞争唯一终局。对已完成的操作取消可返回 Finished，不撤销结果。

**批次与事件。** Batch.flags 位 0 表示取件快照仍有可取项。Event.flags 位 0 表示再次交付，位 1 表示仍有隔离范围，必须禁止复用。其余位为零。kind=1 为文件读，2 为普通就绪，3 为 Execution 启动，4 为 Execution 退出。value 分别为有效前缀长度、就绪位、1、完整退出码。无有效标量时写零。本版四类的 reference 为零。应用按操作号关联自己有权访问的缓冲及代次，未来非零引用须通过新协议解释。

**结局。** outcome=0 成功。正数为读操作的 ReadError 或观察的 PortError，按原操作解释。负数取[核心状态表](./RUST_VERIFIED_CORE_V1.md#L102)的 −13 安全取消、−14 已撤销、−15 关闭、−20 未知、−21 隔离。已确认进度的读允许非零结局与有效前缀同时返回。仍未安全排空时设隔离位，不得使用该范围。PortError 的前六项同 ExecutionError 的前六项。Empty 为即时无事件，Timeout 为等待到期，Full 为即时无空位，Conflict 为重复身份内容不一致或批次冲突，Finished 为操作已结算。

## Port 的领取与关闭

Port 由 Go event 管理，按已授权的会话共用。登记、领取及确认、关闭分别授予。领取者能看到整个 Port 的事件元数据，数据按独立授权取用。提供者只能结算获授的单笔操作。要隔开元数据就使用不同的 Port。以下的 Take 是服务操作，核心 0601 只负责领取一跳 IPC。

**容量。** 设 P 为总容量，R 为已预留未交付，Q 为已完成待领，L 为已领未确认。始终保持 R + Q + L ≤ P。受理占一格，结算把 R 转成 Q，成功取件把 Q 转成 L，确认从 L 释放。再次交付只把 L 转回 Q。容量为 16 时，10 + 4 + 2 已满。新业务立即返回未受理，既不执行 I/O 也不持有缓冲。独立容量等待只提示重新检查，不能占一格或阻塞唯一的消费者。

**取件。** 语言库只暴露一个 Take。已有事件时立即返回至多请求数量，不等凑批。空队列允许只试、等到截止或一直等。超时只结束本次等待。等待者可由运行库挂起，不能持有结果入队依赖的锁、线程或无期限的借用。固定签名如下。

| 形式 | B2 请求 | 成功回复 | 输出范围 |
| --- | ---: | ---: | --- |
| `take_one` | 48 B | 16 B 批头与 48 B 事件 | 无 |
| `take_batch` | 64 B | 16 B 批头 | 一个有界的写目标，后端恰有一个 out 附件 |

- 两者都按 8 B Port 句柄、16 B 取件操作标识、8 B 前批领取号、8 B 等待期限、4 B 输出容量和 4 B 选项排列。无顺带确认时领取号为零。单件容量为 48，批量另加一份 16 B 目标引用。批量容量是 48 的正倍数，按 u32 **字节数** 传递。批量收到一件仍用批量回复。
- 批头为领取号 u64、件数 u32、标志 u32。领取号非零。成功时件数至少一，且不得超过容量除以 48。只写且只解释件数对应的有效前缀。空、超时和业务失败不得伪造成功事件。批量输出须先验证，交付失败不能丢失领取记录。支持长期等待时，代理可先等可取再尝试有界取件，竞争落空就按原期限复查。
- 单事件按顺序包含原操作身份 16 B、应用标签 u64、事件类别 u16、标志 u16、结局 i32、标量 u64、结果引用 u64。标签供分派，可重复。标量可传实际长度、就绪位或完整退出码。结果引用仅供对应受权服务定位，不授予访存或设备权限。取件成功与操作结局分别解释。

**确认。** event 绑定领取会话、会话代次、取件操作标识及规范化条件，记录该批结果和非零领取号。回复丢失时按原身份重查同一批，更换输出区要重新验权。上一批可单独确认或随下次 Take 确认。先幂等处理前批再等待，等待超时不能推翻已生效的确认。重复请求不取新批、不重复释放。超过可重查期限且不能证明结果时报告未知。

**失权。** 领取实例是受权领取会话及其代次。终止时先关闭领取与确认入口，排空旧代已进入的确认。已生效的确认保留。未确认的结果有其他领取者时排回队列，保留原操作身份，标明再次交付，下一次分配新领取号。迟到的旧确认不能释放新批次。进程仍存活不妨碍关闭其已撤权会话。断线、迁移或关闭一份引用本身不证明会话已终止。结果重送不能重做 I/O，不能恢复已归还的缓冲。

**关闭。** 管理关闭先停新登记、续订和新的领取资格，唤醒容量等待者，立即向在途工作请求取消。保留有效领取者、原单笔完成权和全部终局。只有关闭中且核实所有领取会话已封闭排空、没有待激活或可继续领取的授权时，event 才自动放弃未消费结果。开放中暂时无人可领仍保留结果。在途操作照常等终局，R、Q、L 全部归零且清理责任已有明确归属后才能关闭。隔离中的内存继续由 memory 与驱动跟踪。

## 异步文件

单独打开 AsyncFile。它与 [glenda.fs.File@1.0.0](./IDL_V1.md#L58) 可引用同一底层文件。会话、权限、关闭及在途记录各自独立。普通异步读不依赖池或 route。

```text
library glenda.io@1.0.0
using glenda.memory@1.0.0 as mem

error ReadError { Invalid = 1, Denied = 2, Stale = 3, Unsupported = 4,
                  Exhausted = 5, Closed = 6, NotFound = 7, Io = 8,
                  Full = 9, Conflict = 10, NoDirect = 11 }

protocol AsyncFileSystem {
    1 open(size u32, path in bytes[size]) -> grant client<AsyncFile, reader> ! ReadError
    2 open_pool(size u32, path in bytes[size]) -> grant client<AsyncFile, pooled> ! ReadError
}
protocol AsyncFile {
    1 read(memory u64, port u64, file_offset u64, offset u64,
           count u32, options u32) -> () ! ReadError [deduplicated]
    2 read_tagged(memory u64, port u64, file_offset u64, offset u64,
                  count u32, options u32, label u64) -> () ! ReadError [deduplicated]
    3 route(port u64) -> u64 ! ReadError [idempotent]
    4 read_registered(binding mem.Binding, file_offset u64, offset u64,
                      count u32, options u32) -> () ! ReadError [deduplicated]
    5 close() -> () ! ReadError [deduplicated]
}
rights AsyncFileSystem.lookup = { open }
rights AsyncFileSystem.pool_lookup = { open_pool }
rights AsyncFile.reader = { read, read_tagged, close }
rights AsyncFile.pooled = { read, read_tagged, route, read_registered, close }
```

| 方法 | B2 首跳字节 | 契约 |
| --- | ---: | --- |
| AsyncFileSystem.1、2 | 44 | 路径按显式字节长度取一次快照。分别授予 reader 或 pooled。目录和身份来自会话，路径不选择权限域 |
| AsyncFile.1 | 64 | 文件句柄 8、操作标识 16、Memory 句柄 8、Port 句柄 8、文件偏移 8、视图偏移 8、长度 4、选项 4。事件标签为零 |
| AsyncFile.2 | 40，间接 | 末尾增加标签 u64。含头共 72 B，参数块 48 B，下游值区共 64 B。标签不作操作身份 |
| AsyncFile.3 | 16 | 校验本文件会话与目标 Port 的登记资格，返回本调用实例内的非零路线选择项。同一有效关系可重查。关闭或撤权后禁止新增使用 |
| AsyncFile.4 | 64 | Binding 替代两个句柄。引用已按 route 绑定的文件、Port 和目标范围。offset 相对该范围起点。标签为零 |
| AsyncFile.5 | 24 | 封闭此文件引用。已受理的工作保留清理责任，不能因此丢失 Port 的终局 |

**通用参数。** count 非零，file_offset 为绝对文件字节偏移，不改变共享文件偏移，按无溢出区间验权。options 位 0 请求严格零拷贝，其他位为零。业务接纳承诺的是去重登记，不能据此重复发出已经执行的设备工作。严格路径允许源到最终目的地的必要设备传输，禁止中间有效载荷副本。需要继续观察同一数据时使用共享映射。普通路径需要复制时使用独立范围。任何路径都须能证明目标数据完整性与排空条件。

**接纳。** 代理用文件操作标识关联原实例、实际会话、已验证的 Memory 范围及布局代次、Port 和单笔完成权。先检查准入、所需读写授权、严格路径和可用额度，预留 Port 的一格以及独立范围记录，阻断冲突并核对旧访问已经排空。失败时撤回准备，不执行文件 I/O。成功时只发布一份可查的受理记录，随后才允许提供者执行。应用收到的空结果表示受理，数据和结局通过 Port 交付，允许完成先于收据到达。丢收据按同一标识经 Port.query 重查。批量为独立单次请求，业务按前缀接纳，未接纳的后缀不占用任何结果位。核心 0510 的 IPC 受理前缀不能当成业务成功前缀。无法保证业务前缀时，绑定按收据顺序逐项提交。

**缓冲。** 输入使用期禁止冲突写，输出使用期禁止其他读写。校验实际别名、分区、方向、代次和隔离粒度。不能直接隔离时，普通操作可用安全副本，严格请求须在业务开始前拒绝。登记读先由 AsyncFile.route 选择 Port，再对获准的目标视图用 Memory.bind_target 取得 Binding。每次提交仍查两份会话和目标区间，换 Port 时重新登记或改用普通读。需要长期访问时使用独立登记或由有权服务发起并持有另一笔有限借用，提交 IPC 的临时附件不能在回复后沿用。更新登记或复用槽位均须拒绝旧代完成。

**截止和完成。** 业务截止取首次提交的 SQE.deadline。依核心 §8.1，0 仅尝试接纳，接纳后无自动期限，全一无限，有限截止在受理时转为剩余预算。换路径、重查和重试均不重置。到期与 Port.cancel 同样只请求停止。完成前固定范围和清理责任，核对 CPU、服务、设备及远端写入已经离开，恢复仍有效的访问，再交付唯一结果。只交付已确认前缀，成功且长度为零表示 EOF。64 KiB 请求只读到 20 KiB 时，余下 44 KiB 不得当成新数据。若无法确认安全则报告隔离，原缓冲继续计费。用户放弃等待不得产生迟到回写。

**业务错误。** 前六项含义沿用执行协议。NotFound 表示未找到文件，Io 表示实际 I/O 错误，Full 表示无结果位，Conflict 表示范围使用或操作身份冲突，NoDirect 表示不能满足严格路径。拒绝发生在接纳前，接纳后的错误通过 Event 报告。不得用原提交的 cookie 携带应用标签。

**组合。** 顺序、并行、限流与等待任一结果由语言库实现。选择结果不取消其余已受理项。显式竞速须请求取消剩余项并收尾。先确认 Port 不会自动归还应用持有的缓冲，释放缓冲也不确认该批。

## 兼容与验收

兼容身份由库名、协议、版本和方法号共同确定。同一签名只有一种布局。追加方法不得扩张已颁发的权限集。普通 RAM 可在无共享硬件时运行。Shared 仅在 [核心 §21](./RUST_VERIFIED_CORE_V1.md#L1199) 的受限来源和独立上层授权都成立时可用。源设备解绑、目标登记和布局恢复互相独立。迁移 I/O 池先排空并解绑源设备，再注册目标。交接提交前目标失败，确认其残留已排空且旧授权仍有效才可在源端以新代次重新注册，否则保持封闭。

**位置变化。** 已观察的应用句柄、数据地址、TLS、当前环境和只读启动块含义保持不变。普通访问只重建 B2 与本机绑定，不能把旧 H、SQ/CQ、回复权、票据或设备密钥迁给新线程。完成本机提交和归还借用后才可切换，阻塞过久报告暂不能迁移。Port 可独立移交。先封闭旧代的修改权，连同 P/R/Q/L、顺序、记录、领取号、待处理的投递、已确认依据、权限、未决取消、缓冲代次、观察和关闭事实一并交付。没有唯一归属证据时保持封闭。运行库仅在编译器证明可以重建栈和活跃值的等价点切换。未证明时不得声称可混跑。

以下为实现验收要求，静态核对不能代替执行。

| 场景 | 必须成立 |
| --- | --- |
| 引导 | 四种寄存器映射各自解析同一份 64 B 空目录头。缺能力、重复键、伪造边界、非 UTF-8 字节、字符串的末尾 NUL 仅在补齐区等情况按约定处理 |
| 首读 | 初始堆恰为 4096 B 时从偏移 0 读取 4096 成功，偏移 1 在业务前拒绝。无描述符页的应用能正常调用 |
| 授权 | 同号不同协议正确分派。丢失准备、安装和回复，原号只取得同一结果。撤权、退出、确认及记录回收交错不能产生第二份授权 |
| 直接交付 | 以 Port.ack 比较普通和 Call。分别覆盖跨核、无人等待、PENDING、迟到取消、下游身份不足。只有确认未接纳才能回退 |
| 内存 | 19 项分别按权限集正反测试。普通应用只有 8 项基线。恢复三项中撤销一项，另外两项可恢复。缩窄视图不露相邻字节。严格路径拒绝中转 |
| 异步读 | 64 B 普通和登记读、40 B 加 48 B 的带标签读。分别丢收据、撤权、改登记、部分读取、晚到设备完成，检查未受理无副作用，未排空不重用 |
| 取件 | P=1 时 B 领取后仍存活，撤销会话并排空。迟到确认不释放 C 重领的结果。再测旧确认先提交、无消费者及关闭期间有在途请求 |
| 监督 | 创建后暂停，无停止权的创建者不能提前停止。先退出 0、最后退出 7 时结果为 7。另测停止先胜、启动前停止、重复启动和新线程竞争 |
| 拥塞 | 测 16 个能力加 48 段缓冲和 64 段缓冲，另测最大借用量。满载时即使 060F 无接收者，仍能拒绝带附件的 B2 请求并推进控制工作 |
| 性能 | 分列普通首读、标量 Call、提交和按 1、8、16、32 件取件的 CPU 成本、吞吐、尾延迟与内存峰值。全部 Memory 方法都需要结构返回、缓冲或操作号，不能套用标量 Call 的测量值 |
