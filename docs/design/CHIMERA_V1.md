# Glenda Chimera 服务、托管共内核与管理接口 v1.0

> **已冻结 · 2026-12-26**　与 [KHI v1.0](./KHI_V1.md)、[通用 Hypervisor v1.0](./HYPERVISOR_V1.md)、[Rust Verified Core v1.0 修订 10](./RUST_VERIFIED_CORE_V1.md) 联合发布。这里规定同节点、同 ISA 的执行、部署、授权与工具协议。没有跨机迁移保证。XNU 是第一份外来移植目标，原厂 Linux 验证通用硬件路径。设计冻结不代表已经启动任何客体。

## 1 责任和交付单位

- **Environment** 只提供获准的资源视图和版本。看见卷、网络或设备不产生操作资格，停止客体也不删除视图。同分区和跨分区各按原有授权及导入规则处理。
- **system** 负责已批准的 Chimera 服务模块的部署、监督和切换。首主体持有不可委派的 admin。Chimera 持有客体实例的身份、运行状态和设备计划。换部署模式要停服、排空、重建，不能顺带改变客体后端或扩大授权。关工具窗口或关闭观察引用不终止实例。
- **现有提供者** 继续持有实际状态。partition 管资源视图，domain 管预算，resource 管来源、交付与撤销，execution 持有执行资格，memory 负责获准后备、缺页归并、映射和失效，event 管观察，time 管服务期限，communication 提供字节流，Unicorn 与驱动负责设备绑定与排空。硬件 VM 根的活动事实只在核心维护，服务只缓存可重新核对的快照。
- **构建。** 官方服务包位于 services/virtualization/chimera，使用现有 [Go service 清单](./BUILD_SYSTEM_V1.md#L73)，声明 kernel 和 user 两种模式，各自交付 [FatELF](./MODULE_ABI_V1.md#L30)。公共接口来自 interfaces/virtualization/。服务包按实际声明集合交付，产品只激活批准的一种部署。普通管理工具走原生应用 ABI。虚拟化不是单机自举、Linux Persona 或原生 Nginx 的启动前提。

| 执行对象 | 实际承载 | 复用的宿主契约 |
| --- | --- | --- |
| 未修改 Linux | VM1 的每核承载者与硬件 VCPU，完全不启用 KHI | 域 3 根、标准平台、设备后端 |
| 硬件隔离的适配内核 | VM1 执行后端，另按 KHB1 进入，并用 KHI 设备传输代替标准发现 | 运行许可、GPA 复制和中断机制 |
| 托管式可信共内核 | 已批准的受信适配载荷在 Glenda 高地址运行，客体应用是已有域 1 的外部 ABI Thread | 040A、040B、0520、异常端点、现有映射和票据。即使管理服务在用户态，外来内核本体仍在内核态 |

硬件是默认路径。共内核要求显式批准，可信代码错误可影响整个宿主。硬件不可用时不得自动选择共内核。首版不把任意未改的 XNU 打包成普通 Go 模块，也不承诺外来内核本体以非特权用户进程运行。虚拟设备和物理独占授权按实例分别批准。

## 2 计划、实例和状态

**部署输入。** 安装者在本机受信配置中预置计划和独立授权上限。每个计划按非零 plan 与 revision 定位不可变快照，必须包含后端、映像与引导数据的实际长度及摘要、ISA/机器、可运行的 CPU 集、核数、RAM 额度、实例上限、可用资源类别、设备选择及热插拔规则、运行权限、清理责任和可发布协议。摘要算法与[模块装配](./MODULE_ABI_V1.md#L60)一致。使用已核准的不可变内容，不能验完路径后换文件。不新增 TOML 字段或证书体系。

后端 1 为普通 VM1，2 为启用 KHI 的硬件 VM1，3 为托管共内核。1 需要已批准的 Linux Image 与 initramfs，2、3 使用 §5 的适配映像。管理服务模式 1 为 user，2 为 kernel。计划中的启动参数分别受机器配置、映像批准项与使用者授权限制。视图、计划、实例和 CPU 号均只定位，调用时需原会话与有效能力。

| 状态码 | 名称 | 可见事实和下一步 |
| ---: | --- | --- |
| 1 | Prepared | 已保留完整配额、装配停止现场和可撤销授权，尚未执行。可 start 或 stop |
| 2 | Starting | 已发布唯一启动意图。不得第二次启动。失败进入停止清理 |
| 3 | Running | 运行入口可用。KHI 须已 Accept，普通 VM 须已产生实际执行事实，不能凭 Ready 推断登录或应用就绪 |
| 4 | Pausing | 禁止新客体执行，召回当前执行者。管理与清理路径可继续 |
| 5 | Paused | 全体实际停跑。时钟不停，设备未必静止。可 resume 或 stop |
| 6 | Stopping | 禁止启动、恢复、接入新设备或绑定新会话。清理可重入，仍保留原操作记录 |
| 7 | Stopped | 终局与排空已核对。可查询原结果，重新启动必须新建实例代次 |
| 8 | Isolated | 故障或清理证据不足。禁止重入和重授。仅允许核对、封闭及补足清理，确认后转 7 |

创建按计划、身份、分区、视图及订阅规则核实，先预留资源再准备 CPU 和未公开的设备绑定。任一步失败逆序撤销未发布部分。实例的 generation 标识一次启动寿命，stateSeq 从 1 起，每次可见状态改变推进。instance、generation 对在本次启动内唯一。停止后禁止复活旧会话。启动、暂停、继续、停止的响应只确认一次状态转换是否受理。工具以 status 和 event 观察最终状态。stop 优先于并发启动或恢复，不能因旧操作晚到而再次开放入口。

## 3 管理 IDL

本节为精确的 [IDL 修订 4](./IDL_V1.md#L13) 定义表，库名 glenda.chimera@1.0.0。全部方法的业务错误集为 HostError。签名列按 IDL 直接解释，省略重复的错误后缀。I 表示 idempotent，D 表示 deduplicated，G 表示 grant、无重放属性，N 表示无重放属性。方法号为十进制。下表 B2 字节数已计入 8 B 目标、D 或 G 的 16 B 操作号，以及每段缓冲的 16 B 选择项。应用不传 H。prepare 的 view 选择项按[原生 ABI](./NATIVE_ABI_V1.md#L114)核验后转换。普通对象编号仅在本会话中有效。

| 值类型 | 紧密排列的字段 | 长度 |
| --- | --- | ---: |
| ViewInfo | view u64, version u64, partition u64, count u32, flags u32 | 32 |
| Entry | item u64, generation u64, kind u32, flags u32, size u64, name bytes[32] | 64 |
| PlanInfo | plan u64, revision u64, backend u32, mode u32, machine u32, cpus u32, ram u64, required u64 | 48 |
| Status | instance u64, generation u64, state_seq u64, state u32, flags u32, code u64, blockers u64 | 48 |
| Result | code u64, written u32, flags u32 | 16 |
| Binding | device u64, bind_gen u64, item u64, item_gen u64, kind u32, state u32, reason u32, flags u32 | 48 |

| 协议 | 方法签名 | 类别 | B2 字节 |
| --- | --- | --- | ---: |
| View | 1 info() -> ViewInfo | I | 8 |
| View | 2 next(version u64, after u64) -> Entry | I | 24 |
| View | 3 close() -> () | N | 8 |
| Manager | 1 plan(plan u64) -> PlanInfo | I | 16 |
| Manager | 2 prepare(plan u64, revision u64, view u64, version u64) -> grant client<Guest, operator> | G | 56 |
| Manager | 3 inspect(instance u64, generation u64) -> grant client<Guest, observer> | G | 40 |
| Manager | 4 control(instance u64, generation u64) -> grant client<Guest, operator> | G | 40 |
| Manager | 5 close() -> () | N | 8 |
| Guest | 1 status() -> Status | I | 8 |
| Guest | 2 start(state_seq u64) -> u64 | D | 32 |
| Guest | 3 pause(state_seq u64) -> u64 | D | 32 |
| Guest | 4 resume(state_seq u64) -> u64 | D | 32 |
| Guest | 5 stop(state_seq u64, code u64, force bool) -> u64 | D | 41 |
| Guest | 6 device(after u64) -> Binding | I | 16 |
| Guest | 7 close() -> () | N | 8 |
| Access | 1 console() -> grant client<Stream, duplex> | G | 24 |
| Access | 2 channel(slot u64) -> grant client<Stream, duplex> | G | 32 |
| Access | 3 close() -> () | N | 8 |
| Stream | 1 read(count u32, dst out bytes[count]) -> u32 | N | 28 |
| Stream | 2 write(count u32, src in bytes[count]) -> u32 | N | 28 |
| Stream | 3 half_close() -> () | N | 8 |
| Stream | 4 close() -> () | N | 8 |
| Agent | 1 run(program u64, argc u32, size u32, args in bytes[size], capacity u32, dst out bytes[capacity]) -> Result | N | 60 |
| Agent | 2 close() -> () | N | 8 |

**权限集。** View.reader={1,2,3}。Manager.audit={1,3,5}，Manager.launch={1,2,3,5}，Manager.manage={1,2,3,4,5}。Guest.observer={1,6,7}，Guest.operator={1,2,3,4,5,6,7}。Access.terminal={1,3}，Access.tunnel={2,3}。Stream.reader={1,4}，Stream.duplex={1,2,3,4}。Agent.execute={1,2}。编号集合生成时按表转换为实际方法名。每个授权另受其计划、实例、目标槽、可用资源和分区上限限制。force=true 需要管理者另行核准的强停范围，不能仅凭取得 operator 推断。Access 与 Agent 的会话在实例发布后由配置的服务发现通路按 D87 独立交付，不能仅凭输入一个 instance 取得。Guest 权限不包含控制台、代理、透明通道或文件权限。

**错误。** Invalid=1，Denied=2，Unsupported=3，Stale=4，Busy=5，NoResource=6，Closed=7，Conflict=8，Io=9，Isolated=10。传输 UNKNOWN、丢回复及取消按 IDL 保留。D 操作在实例锁内先核对重复操作，再比较 state_seq，原子提交意图、推进的序号和受理收据，返回该序号。只在首次提交派发一次后续工作。原号重查不重复外部效果。记录丢失报 UNKNOWN。G 操作沿用 [D87](./IDL_V1.md#L135)，准备和会话发布失败须清理。普通数据读写、停写和关闭不因超时自动重放。

**字段和枚举。** 未定义 flags 置零。View 由 partition 提供，Manager 由 Chimera 提供。prepare 的 view 是当前应用 View 句柄，必须另有获准计划对该视图的使用许可。不会把查看权提升为设备权。View.next 与 Guest.device 取严格大于 after 的最小可见编号，0 起、全零表示结束。View 版本改变报 Stale。Guest.device 为实时查询，客户端对设备代次重查。Entry.kind 与 Binding.kind 依次为 1 卷、2 网口、3 控制台、4 独占设备、5 VF、6 通道。item_gen 对应 Entry.generation。size 为可公开的容量字节数，未知为零。name 为可显示 UTF-8，首个 NUL 后填零，最多 31 字节。Binding.state 依 [KHI §6](./KHI_V1.md#L140)，reason 零或 HostError。PlanInfo.required 为启动必需的核心特性位。Status.flags 位 0 为终局码有效，位 1 为有隔离资源。code 为原始 u64，blockers 位 0..5 依次为执行、异常、设备、DMA、映射、回调未清。当状态为 7 时 blockers 必为零。

**观察。** Port.observe 对 Guest 要求 status 权，目标掩码 1、2、4、8 分别表示已启动、已暂停、已停止、隔离，任选一项。前两项取当前状态 3 或 5，后两项为 7 或 8。View 要求 info 权，观察变更使用另取的 View 会话所持最后确认版本，掩码 1。首次读取前先取一次 info。成功 info 令该会话确认其返回版本，已有观察保存原登记版本，不能被后续 info 重置。每个观察者使用独立的 View 会话。终局无法再满足所等条件时按原 Port 的关闭规则结算。使用既有一次性就绪事件 kind=2，value 为命中的掩码，reference=0，收到后读最新状态，不扩大原 ABI 事件类型。

**工具。** glenda env 的资源编辑通过原有 partition 管理路径，info 与 next 只读。glenda guest 依次查询计划、prepare、start、观察并查询实际状态。暂停、继续和停机先取 state_seq。持独立 Access 的工具才能取控制台或透明通道。Stream 每次 1..65536 字节，返回实际数量，读零为 EOF，half_close 仅关闭写端。关闭工具引用不替代 stop。构建器的 run/debug 仍用于启动 Glenda 自身的 QEMU 会话。

## 4 授权、设备与客体导出

**视图订阅。** 必须先有获批准的规则，不能依据设备名称取得权限。每条规则由不可变计划限定来源分支、资源种类、接入方式、允许的权限、数量上限和是否自动接入。Chimera 读取 View 的快照、登记一次性观察再复查，首次启动、版本跳变或重连均按当前视图重新比对。实际状态由提供者持有，不能把目录事件当成新增授权。按 (实例代次、规则、资源身份、资源代次) 去重，多个规则命中同一资源也只建立一份实际绑定，不能自动合并权限。

- 先检查分区导入、有效来源、设备隔离组和复位范围，再预留实际资源。新资源的授权不超过请求、规则、来源和分区上限的交集。独占设备由 Unicorn 一次裁决，在旧驱动退出、旧 DMA 与中断排空前不可接管。
- 设备准备完后再复核视图和实例代次，先确认设备后端可用，再允许客体发现。虚拟卷以受权的逻辑引用和 VirtIO 暴露。只有独占且可独立隔离、复位和收回的物理设备或 VF 可交给客体驱动。没有热插拔资格的普通 VM1 只报告候选和 Conflict，不擅改已交付的 DTB，不代用户重启。已协商 KHI 热插拔的实例按目录代次发事件。
- 普通卸载仍有活动引用则 Busy。显式撤销立即封闭该授权分支和派生引用，异步排空。拔除使整个原设备实例失效。同一地址重现须重新核验。下线、取消、队列已关闭和硬件已排空分别判断。退出失败的后备、设备和配额保留隔离占用。直通与虚拟模式之间的变更要先解绑并取得新代次。

**接口导出。** 每条导出由管理员预先把客体端口绑定到一个确切协议、版本、方法集与访问上限，resource 负责将本地主体绑定到本实例的代理会话。首次发布或已有服务打开时再授予真实的 IDL 客户端。禁止接受客体上报的协议名或方法号作为授权依据。类型化文件访问沿用 [FileSystem 与 File](./IDL_V1.md#L55)，Agent、Access 分别经管理员配置的独立入口取得。普通工具不能凭 Guest 变成这些协议的客户。v1 的类型化通道支持受控标量、定长结果、至多一个输入及一个输出缓冲和单个 grant，其他签名在绑定前拒绝。

Agent.run 只接受获准的非零 program 和客体内代理允许的参数。args 是小端 u32 元素数及按序重复的 u32 字节长度与无内嵌 NUL 的字节，元素数必须等于 argc，精确消费 size，最多 128 项、合计 32768 B。容量 1..65536 B。由客体代理核验自身用户身份和权限，在获准环境中启动指定程序，返回退出码及合并的标准输出和错误前缀，written 不超过容量，flags 位 0 表示截断。不能把字节串交给未经授权的通用 shell。超时或断开不证明命令未运行。不使用自动重放。

### 4.1 类型化通道的互通帧

采用 [KHI §6](./KHI_V1.md#L140) 的两条队列，每条链一帧。0 从宿主到客体，1 从客体到宿主。设备以 bindGen 限定本代协议。DeviceInfo 为 [channelGen,flags,maxIn,maxOut]，每项 u64。flags=0，maxIn、maxOut 是允许的有效缓冲字节上限，均不超过 65536。通道对应的发布计划已确定协议，不能在帧内换协议。每个方向都须准备至少 128+相应最大有效缓冲的链容量，实传按确切帧长。请求、响应一次配对，支持乱序和独立背压。

| 偏移 | 字段 | 含义 |
| ---: | --- | --- |
| 0 | magic:u8[4],major:u16,kind:u16 | ASCII KHR1，1。kind 1 请求、2 回复 |
| 8 | channelGen:u64,serial:u64,session:u64 | 当前通道代次、单调不复用的请求号、本代受权会话选择项。初始入口 session=1 |
| 32 | serviceOp:u32,flags:u32 | 原 IDL 方法号。位 0 声明本次结果为 grant，其他位为零 |
| 40 | valueBytes:u32,inputBytes:u32,outputBytes:u32,business:i32 | IDL 值区长度、输入字节、输出容量或有效量、明确的业务结果码 |
| 56 | token:u64 | 常规请求为零。grant 成功回复为客体预备的新非零会话号，不能等于仍有效的会话号或复用本通道旧号 |
| 64 | 紧密值区及缓冲正文 | valueBytes≤64。请求总长 64+valueBytes+inputBytes。回复总长 64+valueBytes+outputBytes |

请求 business=0。值区等于原 IDL 普通值区，含协议规定的 16 B 操作标识，跳过附件。缓冲由受审代理在本跳查验和暂存，不转交真实借用或原生地址。输入、输出字节须与方法约定一致。响应回显原代次、serial、session、serviceOp 和 flags，inputBytes=0。标量按声明宽度紧密编码，结构按原布局，grant 成功回显原操作标识。非 grant 回复 token=0。失败仅含协议允许的正 business，其他长度及 token 为零。未知、失联和畸形帧按传输错误处置，绝不解释为成功或据此重放。

代理在本地用实际授权执行 grant 安装与确认，成功才允许通过 token 发后续业务。原主体退出、grant 交付失败或分支撤销时先封闭本地调用，再用该协议的 close 释放客体会话。无法确认则保留清理责任直至断开该代。导出的 grant 目标需有已知的关闭方法。代理按原协议固定目标类型及权限，token 在本代通道内解释。禁止传递核心凭据。透明通道完全不解析 KHR1，将类型化授权降为可任意发送字节的隧道必须拒绝。

## 5 托管式共内核

### 5.1 装配边界

**双态的是 Chimera。** Go 实例只能使用已冻结的服务装载与运行时入口。托管载荷是一个单独批准、按本机 ISA 预链接的外来内核映像，带受审机器适配代码。由 system 监督其寿命，已有首主体执行受信登记。载荷不是新增的 Glenda 模块种类、Go 插件、GHT1 函数、Direct Call 目标或可用管理钩子调用的业务对象。它不进入 Go 共享堆。独立服务间只经授权 IDL 交互。处理需要 CPU 本地上下文的入口必须回到该核自己的承载者。

**KHP1 交付格式。** 适配后的外来内核使用一种内层载荷格式，两种后端分别批准产物。对已适配映像按原类的工具流程完成所有重定位和机器层链接，目标不搜索外部符号。普通 Linux 按 VM1 直接引导，不解析此头。校验整个文件的实际长度、批准摘要和目标类型。所有字段小端，未用为零，偏移为十进制。头 176 B，所有 u64 长度和地址先做溢出检查。

| 偏移 | 字段 | 约束 |
| ---: | --- | --- |
| 0 | magic:u8[4],major:u16,minor:u16 | ASCII KHP1，1、0 |
| 8 | machine:u16,backend:u16,pageShift:u8,z:u8[3] | 183，2 或 3，12。与批准组合相同 |
| 16 | total:u64,entryOff:u64 | 整文件字节数，RX 内 4 B 对齐、落在文件实际代码内的入口偏移 |
| 32 | stackBytes:u64,tlsOff:u64,tlsStride:u64 | 受信承载栈至少 16 KiB，按页向上核定。托管端 TLS 从 RW 段指定位置起每核独占一槽，16 B 对齐，远离静态有效内容 |
| 56 | bindOff:u64,bindBytes:u64,features:u64 | 托管端 R 段内预留的本机启动记录及必需的核心特性。硬件产物的两个 bind 字段为零 |
| 80 | 三项 32 B 段描述 | 固定 RX、R、RW 顺序。每项为 [base,fileOff,fileBytes,memBytes]，各字段 u64 |

三个段的 base、fileOff、memBytes 按本机页对齐，memBytes 正、fileBytes≤memBytes。非空文件段在头之后、无重叠、空洞填零，末个有效字节决定 total。运行范围互不相交，静态内容之外清零，禁止运行期自改宿主代码。硬件 base 为 GPA，入口指向 KHI 引导桩，硬件产物的 stackBytes、tlsOff、tlsStride 置零，实际 CPU 栈和 TLS 由桩在获准 RAM 中准备。托管 base 为审核通过的监督态地址，按 [核心 §9.4](./RUST_VERIFIED_CORE_V1.md#L659) 每段一个专用普通 Frame，不能满足物理范围或地址冲突则拒绝。仅托管端要求 R 段的本机记录位于文件内容之后且完整落在内存范围内。托管端的 RW 范围须覆盖全部 TLS 槽。对同一托管实例，每核入口共用静态段，独有受信栈、TLS、TX/RX、Notification 和 principal。不能调用 0520 改变已登记的线程级别。需要映射专用 RAM 或设备时另走 040B/040C。映像未使用的数据映射不能提供执行权。

**托管记录。** 只有后端 3 使用。bindOff 按 8 B 对齐。记录由首主体在段只读发布前填充，受信入口按预链接位置读取。固定 64 B 头依次为 [magic:u8[4],major:u16,minor:u16,bytes:u32,count:u32,instance:u64,generation:u64,khbVA:u64,khbBytes:u64,tlsBase:u64,tlsStride:u64]。magic=KHS1，1、0。bytes=64+32×count≤bindBytes。khbVA 指向本机只读映射的 KHB1 等价副本，khbBytes 为其 total。入口使用 B0–B3 的既定含义，借自身 TLS 槽索引确定逻辑 CPU，核对实际主体和 CPU 记录。KHS1 不交给客体应用或硬件客体。 托管端预先将 KHB1 放在同一 R 段内 bindOff+bindBytes 处，按 8 B 对齐并预留完整总长，khbVA 指向这里。self 为引导块在客体逻辑地址图中的对应值。真实入口按 KHS1 的地址访问，不把 self 当宿主 VA。

每个 32 B 项为 [kind:u32,index:u32,localH:u64,rights:u64,bindingGen:u64]。kind 1 本核异常端点 RECV+BIND，2 本核专用通知 WAIT+SIGNAL，3 本实例管理端点 SEND，4 映射提供者 SEND，5 设备/通信提供者 SEND，6 调度提供者 SEND，7 本地专用窗口的查询支持。1、2 必须各有 cpuCount 项，按逻辑 CPU 编号，3、4、6、7 索引为零，5 按批准的设备或服务槽。3、4、6、7 各一项。7 为受信 StartInfo.space 的本机查询角色，因启动前不知线程私有 H，记录 localH=0、rights=Q，在本机通过 StartInfo 及 040C 取得。其余条目均须事先安装到该受信 CSpace，不能写源空间的 H。多个承载者借同一实例的服务端点时仍按真实主体核验。记录不是活授权表。受信运行所需的映射在工作前通过获准的 040B 窗口准备。按 KHB1 的次序将可映射的固定 RAM 与共享控制后备在窗口 RAM 段内逐页紧排，设备另在 MMIO 段内按实际绑定映射。KHB1 自身、映像和执行页不产生可写别名。需要转为应用执行页时，必须先撤销真实冲突映射，确认排空，保留逻辑地址和对应窗口空洞。移植层对所需容量和 mapLimit 做准入核验，不允许把空洞当作连续可读内存。

### 5.2 两类线程与进入条件

每逻辑 CPU 一条固定受信承载线程，客体应用每个用户线程一条 0520 mode=1 的 Thread。用户线程共用所属进程的域 1 根，CSpace 与受信载荷分离，窗口要从用户布局中排除。纯客体内核线程由移植代码管理。必要时把异常端点的[0606 事件位 3](./RUST_VERIFIED_CORE_V1.md#L523)和设备完成、停止请求等不同位汇入本核 Notification，先收割待办再用 0703 等待。不能让唯一能完成设备请求的线程只阻塞在 FaultTake。 为 0606 使用上段 kind 2 的独立通知，不从 StartInfo.notify 的 WAIT 权推导 SIGNAL。按各来源登记位和前次观察序号复查。每次对外返回前验证实际的任务、许可代次、线程及停止记录。

- **执行资格。** execution 在已有计划中按 (instance,generation,cpu) 保存获选客体任务、实际 Thread、许可的 decisionID 与结算进度。反向保证同一任务至多被一核选中。旧任务未停跑或既有许可仍可用时，禁止同时放行新任务。受信处理者的清理机会不等于继续运行客体业务的许可。抢占只结束一次物理执行，不能推断客体主动换任务。
- **原主体。** A 在逻辑 CPU 0 陷入，实际受领者 M0 用 0610 固定原 fault 和 workSeq，必要时经 0611、0612 取现场。共享端点不能根据 CPU 号推测领取者。A 阻塞后客体可选 B。日后 A 在 CPU 1 具备执行资格时，仍由 M0 通过 0613 结算原停止。M1 只能回送结果。AGAIN 后用 0614 复查，不能重复读盘、消费数据或重放用户系统调用。0613 不能换根，跨核移动实际 Thread 仍按 0523、0524 的状态要求，先解除未决停止条件再移交。原主体丢失则封闭并交监督者处理。
- **真实页表。** 客体维护逻辑 pmap 和页号。获准 RAM 在启动前准备并固定，按范围解析 GPA 到 Frame、偏移和权限。在已有域 1 根按 0304–030A 完成映射和失效。撤销优先，遇冲突必须复查。地址空间标识和硬件根由 Glenda 管理。严禁交付宿主页表子树、向量写权或 HHDM。共内核页也不适用 VM 私有页的二阶段例外。
- **异常。** 按实际绑定分派，不能先看调用号。移植层解释 XNU 的 ARM64 X16、Mach/BSD 和多寄存器返回，合法时用 0613 action 2。普通缺页修好用 1。宿主硬件错误、受信线程自身的非法现场不能送给用户异常处理器。外来“关中断”只影响其虚拟状态，真实向量和抢占保持归宿主。没有新的 Rust 共内核方法。

### 5.3 栈、TLS 与运行时准入

**受信载荷。** 040A 的每条承载线程独占一份核定过上界的固定常驻栈。外来机器层必须把阻塞点转换为显式可恢复状态，或在获准的同一常驻栈范围内完成有界切换。v1 互通基线使用显式续执行记录。保存任务的必要寄存器、客体逻辑栈状态、下一入口、TLS 与扩展状态，回到该承载者自己的稳定循环后才能选择另一内部任务。不能把 SP 切到未登记的任意客体页、悬挂 Go 栈、其他承载者的栈或硬中断栈。真实宿主 TLS、每核基址、异常向量、真实中断屏蔽和物理根不可被移植代码接管。内部任务选择不占 KHI 命令槽。

**Go 边界。** Chimera 的管理方法按普通 Go 服务执行。受信载荷以独立执行上下文启动，不能作为可调用的 Go 函数或 GHT1 助手注册。硬件路径的 Go 承载者须在获批的运行时边界进入 0905，进入前发布所有 Go 根和可扫描的挂起状态，把跨边界值变成可保活的非堆记录，释放普通 P，固定原 M 与主体。返回后在允许的安全点取得执行资格再访问 Go 堆。硬件计时、抢占和唤醒不得等待共享 GC。受信载荷自身不使用 Go 堆。GC 暂停时普通服务可延后，宿主仍须能停止执行、保持引用并完成必要的内核清理。

**XNU 第一阶段。** 从公开的 [xnu-12377.1.9](https://github.com/apple-oss-distributions/xnu/tree/xnu-12377.1.9) ARM64 源码制作按机器层适配的载荷。移植 [Switch_context 和 Call_continuation](https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.1.9/osfmk/arm64/cswitch.s#L278-L338)、pmap、计时、线程指针、系统调用及设备前端，验证两个内部任务在阻塞、抢占、恢复和退出时的栈归属。真实移植还必须核对 TPIDRRO_EL0、指针认证、所需 SVC、FP/SIMD、地址布局和多核状态。普通用户 Context 未表达的必要能力不得凭空假定。任何依赖无法合法适配时，明确返回 Unsupported 并指出原因。不得绕过可信栈规则或借修订 10 改写共内核接口。受控试验程序、真实 XNU 和完整 Darwin 用户空间分别记录，不能互代。

## 6 停止、撤权与回收

1. **关闭新增工作。** Chimera 串行提交 Stopping，关闭对外发布和自动挂接，禁止新客体应用执行许可和新的 VM 进入，保留管理、完成、受领者回送、中断排空及清理所需预算。停止接纳与停止承载线程分别判定。
2. **取得停跑证据。** VM 按门控、召回和实际退出处理。托管应用按 [0523 的等待约束](./RUST_VERIFIED_CORE_V1.md#L602) 处理。若 A 处于状态 6，不能先停 M0 再等 A 的 Stop。正常停服由 M0 完成原处置，已登记的停止要求使线程不再重入。管理者有强停权时可用 0526 封闭旧恢复，实际退出仍须核验。原主体丢失不得冒领。任何路径未证实停跑就不能交给新实例。
3. **独立排空。** 等待旧设备请求、关联的授权分支、快路径与异步票据。必须保留完成中断或切换到获准轮询。队列、DMA、CPU 映射和外来栈各自提供退出证据。已撤销、已超时或 CPU 已退出都不能证明硬件停止。未确认范围继续计费并隔离。
4. **结束受信工作。** 回到每个承载者的稳定入口，核对无活动的外来帧、TLS 引用、待恢复续执行记录、未决原始凭据及能进入旧代码的回调。收齐清理结果后才停止承载者并解映射。Chimera 模块自身的卸载另经 [quiesce、drain、finish 与注销](./MODULE_ABI_V1.md#L260)。只关一台 VM 不触发其他实例或公共服务模块的卸载。
5. **终局。** 仍有不确定的外部效果时保留相应 Unknown，不能因为重启重放。全部可回收项已清、无隔离依赖后提交 Stopped 并发布唯一终局码。用户态管理者崩溃后由独立监督者封闭旧实例并按清单清理。受信代码破坏本机一致性时转入系统故障处理，不能承诺原地恢复。

## 7 交付验收

| 编号 | 测试动作 | 通过条件 |
| --- | --- | --- |
| C1 | 同一管理源码分别构建 user、kernel，两种模式各运行硬件 VM 与托管内核 | 管理 ABI 与授权相同。记录真实运行级别、镜像摘要、适配 ID、核数与设备。用户态管理者没有 admin |
| C2 | 两个实例观察同一视图，重复新增，竞争独占，准备中撤权，原地址换设备 | 不遗漏、不重复挂接、不双授，旧代不能重新打开。停实例后视图仍存活 |
| C3 | 分别只给观察、控制台、只读文件、透明通道、执行代理与管理权 | 任意一项不能推导另一项。旧 token、错误协议、跨代会话与未导入资源均被拒绝 |
| C4 | A 在 M0 阻塞，B 运行，A 改选到另一核，设备完成与 Kick、停服竞争 | 只有原主体完成一次 fault。无两条用户任务同时占同一逻辑 CPU，Stop 不依赖已经被停掉的处理者 |
| C5 | 内部任务交替切换，注入宿主抢占、普通 Go STW、停止和旧回调 | 已登记的真实栈和 TLS 不被替换。GC 可完成收拢，无旧调用帧还能进入已回收代码 |
| C6 | 设备复位超时、强停后迟到写回、管理者退出、模式切换、控制台断开 | 未排空范围不重授。普通会话关闭不自动延续到新实例。工具断开不终止客体 |
| C7 | 关闭 KHI 引导原厂 Linux，再用两种执行后端跑同一套 KHI 夹具 | [VM1 验收](./HYPERVISOR_V1.md#L144)与 [KHI 验收](./KHI_V1.md#L152)各自通过。不得用虚拟机替代 Linux Persona 的 Alpine 认证 |

静态验收核对固定结构长度、权限集、摘要、跨文档编号和方法输入上限。运行验收另报通过、失败、未测或不支持。必验组合的未测或不支持不得计为通过。比较 CPU 归还、事件等待、队列发布、尾延迟和物理占用时，使用相同配置、相同工作负载与明确的快路径开关。
