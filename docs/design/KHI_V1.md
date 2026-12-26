# Glenda Kernel Hosting Interface v1.0

> **已冻结 · 2026-12-26**　KHI 是适配内核与 Glenda 之间的机器接口。FKI 仅指 XNULinux 上游接口。依据 K01–K35 和审查后修订的 K11，冻结启动、CPU 进入与归还、受权内存、时钟与事件、设备和通道。外来内核的源码适配、实机性能和特定系统兼容性仍需实现与验证。

## 1 共用边界

[Chimera](./CHIMERA_V1.md) 持有实例。硬件后端按[通用 Hypervisor](./HYPERVISOR_V1.md) 使用域 3 根和 VCPU，托管式共内核使用受信服务和真实的 Glenda 用户线程。两者使用同一份 KHI 启动、事件和队列布局。原厂 Linux 的直接引导不提供 KHI，未协商时拒绝 KHI 入口。

| 动作 | 载体 | 谁能完成 |
| --- | --- | --- |
| 当前 CPU 让出、等待和结束 | 直接归还本次执行，不分配命令描述符 | 当前承载者依据真实归还现场结算 |
| 已经建立的设备队列发布 | 数据只写本设备的队列，直接敲绑定门铃 | 设备后端收割，完成仍写原设备队列 |
| 需要参数和独立结果的管理操作 | 每实例一条共享控制 virtqueue | 任何本实例承载者可短时取件，按请求号回送，不能取得其他 CPU 的恢复权 |
| 宿主强制抢占、撤销、硬件异常 | 独立的宿主执行和资源机制 | 无须空槽、客体协作或等待控制服务回复 |

这里不固定文件、套接字、GPU 或命令执行的宿主系统调用。设备使用 VirtIO 或获准的物理直通，业务使用获批 IDL 或字节流。KHI 不解释 Mach、BSD、Linux errno，也不传宿主指针、真实 H、根权、物理 IRQ 或裸 HPA。

### 1.1 同源实现规则

外来内核共用启动解析、逻辑 CPU、GPA 分配、控制环、设备前端和事件确认。只替换启动与返回桩、计数读取、实际地址空间安装及异常上下文适配。Glenda 服务共用实例、权限审核、命令消费、设备后端、完成及停止状态。不得把硬件 Exit、用户 fault、设备完成号和核心失效票据合并为能跨主体交付的令牌。

本版硬件和托管移植的必验组合为 AArch64 小端、64 位、同 ISA。共享记录格式与 ISA 无关。其他体系结构仍按其独立的核心能力准入，未定义对应机器入口时 KHI 返回 Unsupported。四架构的 Glenda 模块交付与外来映像的可用 ISA 分开检查。

## 2 启动块

**字节规则。** 本文数值默认十进制，0x 前缀为十六进制。固定小端，无隐含填充。方括号字段默认 u64，z 必须为零，位号从零算。GPA 是本实例的客体物理地址，区间左闭右开。任何加法、乘法、向上对齐、位移及边界检查必须先验证无溢出。实例标识与代次非零且不回绕。所有 GPA 指向获准区域，最小公共粒度 G 为 1 左移 pageShift。不得按地址值推断权限。

**首次进入。** 适配器先于外来内核标准启动函数运行。VM1 从非安全 EL1h、一级 MMU 关闭进入，PC 指向获准的本机引导桩，X0=启动块 GPA，X1=total，X2–X3=0，其他寄存器和状态按 VM1。托管模式由已批准的受信入口从本地装配记录取得相同字节和范围视图，进入移植层时传递同一对逻辑值，不能把 040A 的 B0–B3 改成客体参数。移植层负责建立内核本身要求的启动格式。辅核只通过本节的 CPU 表及 §5 的启动操作加入。

**KHB1 头，160 B。** 启动者填好后只读、不可执行，使用到本实例退出。接收者验证整块后再产生副作用。字节 0..total 不含尾部页填充。

| 偏移 | 字段 | 约束 |
| ---: | --- | --- |
| 0 | magic:u8[4],major:u16,minor:u16 | ASCII KHB1，1、0 |
| 8 | total:u32,cpuCount:u16,regionCount:u16 | 1..8 核，1..256 区间 |
| 16 | offered,required | 见下方。required 必须是 offered 子集 |
| 32 | instance,instanceGen | 稳定实例标识与本次运行代次 |
| 48 | machine:u16,pageShift:u8,bootCpu:u8,depth:u16,z:u16 | 首个组合 183、12、0，depth 为 8..256 的二次幂 |
| 56 | self | 本块 GPA，按 G 对齐 |
| 64 | counterHz | 非零，所有 CPU 一致 |
| 72 | cpuOff:u32,regionOff:u32 | cpuOff=160，regionOff=160+32×cpuCount |
| 80 | desc,avail,used | 共享控制队列的三个 GPA，分别对齐至 G |
| 104 | pool,poolBytes | 控制缓冲区，pool 按 G 对齐，poolBytes=64×depth |
| 120 | events,eventBytes | 只读事件页，按 G 对齐，eventBytes=64×cpuCount |
| 136 | payload,payloadBytes | 只读的外来引导参数，可同时为零。若有则按 G 对齐，解释由映像适配器约定 |
| 152 | catalogGen | 初始设备目录代次。只是快照，实际访问须重新核验 |

特性位 0 控制队列、1 直接 CPU 归还、2 直接设备通知、3 事件复查均为必需，4 允许在线目录变化，5 允许物理设备，6 允许透明字节流，7 允许类型化服务，8 允许多 CPU。单核不置位 8，多核必须在两个掩码中同时置位 8。首个主核第一次控制请求为 Accept，选择包含 required 的已知 offered 子集。未识别的可选位忽略，缺少必需位拒绝启动。初始控制队列、时钟读取和归还不依赖 Accept。未确认前不得启用设备。控制区与设备页使用一致的普通 RAM，机器层对多字节共享访问执行相应屏障。 双后端统一使用每秒 counterHz 个 tick 的连续计数。硬件适配器读 CNTVCT_EL0，托管适配器按启动时核定的单调原点将 0407 的纳秒向下换算成 tick，使用足够宽的中间值，等待换回纳秒向上取整。仅在同一实例内比较绝对 tick。

**CPU 表。** 每项 32 B，[cpu,affinity,eventSource,flags]。按 cpu=0..cpuCount−1 排列，VM1 的 affinity 取虚拟 MPIDR 亲和部分。flags 仅位 0 表示主核，恰一项。eventSource=64+cpu，作为本实例事件来源，硬件后端使用同号单播 SPI，托管端映射到本逻辑 CPU 的受权通知。客体编号和物理核编号无对应义务。

**区域表。** 每项 32 B，[base,bytes,kind:u32,access:u32,regionGen]。total=regionOff+32×regionCount。区间按 base 递增，非空、G 对齐、不相交。access 位 0/1/2 为客体 R/W/X。1 普通 RAM，2 保留的启动或载荷数据 R，3 客体写入的描述符、avail、控制池及受权共享数据 RW，4 宿主写入的 used 和事件区 R，5 设备 MMIO，6 适配映像 RX。只有硬件 VM 的私有普通 RAM 可以具备二阶段 W+X。托管 RAM 中的执行页在实际映射时按宿主 W^X 单独改权。任何未列出区间均不得使用。启动块、载荷、事件、队列各段按 G 向上取整占用独立范围，不能交叠，尾部必须清零。只有 RAM 和已单独获准的设备数据区可以进入普通 I/O，控制页、队列和客体应用页的用途不可混用。 硬件端的 KHI 控制页使用非私有、不可执行的普通 RAM。宿主按获准的 CPU 域映射或 040B 专窗取得对应方向，尤其 used 和 events 为客体只读、宿主可写。不能用 0324 写入未给客体 W 的叶。普通 Linux 在动态 RAM 中自建的设备队列另按 VM1 §5。只读的控制字段不代替宿主私有的授权记录。

**固定互通样本。** 双核、depth=64，self=0x41000000，desc、avail、used、pool、events 自 0x41001000 起按上述顺序各占 4 KiB，payload 为空。取下面 6 项，regionGen=1。cpuOff=160，regionOff=224，total=416，poolBytes=4096，eventBytes=128。offered=required=0x10f。其余未列出地址对该夹具无效。

| GPA 区间 | kind | access |
| --- | ---: | ---: |
| [0x40000000,0x41000000) | 1 | 3 |
| [0x41000000,0x41001000) | 2 | 1 |
| [0x41001000,0x41003000) | 3 | 3 |
| [0x41003000,0x41004000) | 4 | 1 |
| [0x41004000,0x41005000) | 3 | 3 |
| [0x41005000,0x41006000) | 4 | 1 |

该样本只验证编解码，实机另列可执行入口、必要 RAM 和实际设备范围。

## 3 当前 CPU 的直接入口和门铃

AArch64 硬件客体仅从批准的监督态执行 HVC #0，X0 为下列保留的本机 KHI 功能号，X1–X4 按顺序传递四个 u64，无参数位置写零。采用 [SMCCC 的 vendor hypervisor 编码空间](https://github.com/torvalds/linux/blob/v6.18/include/linux/arm-smccc.h#L46-L60)，号码仅在已协商的 Glenda 机器配置内分配，若平台已有冲突须拒绝组合。返回 X0 为有符号状态。托管后端通过受审本地返回桩交付同样的原因和参数，切回原受信承载者的受控上下文。两个后端都不把用户 SVC 解释成 KHI。实际 CPU 来自硬件退出或已登记的本机运行记录。

| 功能号 | 动作 | X1、X2、X3、X4 | 条件与结果 |
| --- | --- | --- | --- |
| 0xC6004700 | Yield | 0,0,0,0 | 结束本次占用，保留可恢复现场，下次获准后从下一位置继续 |
| 0xC6004701 | Idle | observed,deadline,0,0 | 仅申请当前 CPU 休眠。deadline 是本 VM 计数绝对 tick，0 只查，MAX 无期限 |
| 0xC6004702 | Leave | kind,code,0,0 | kind=1 当前核下线，2 客体停止，3 请求重启，4 报告严重错误。2–4 交给管理策略核验。获准后不回旧现场 |
| 0xC6004703 | Notify | device,bindGen,queue,queueGen | device=0 时只表示控制环，bindGen=instanceGen，queue=0，queueGen=instanceGen。否则核对当前设备、精确队列及两种代次 |

除 Leave 获准不返回外，成功为 0，失败用 §5 的负状态。无门铃可代替真实退出来证明停跑。硬件路径由 reason 4 取得功能号，0903 保存参数，记录效果后 0906 action 2。Idle 可暂存退出并由宿主定时服务与事件源共同唤醒，不能把 reason 4 交给只接受 reason 5 的 090D。Yield 先完成本次退出再让出线程。托管应用的调度许可、陷阱和清理按 [Chimera §5](./CHIMERA_V1.md) 处理。

通知成功只表示对应来源已可复查。设备前端按自己的 virtqueue 先发布，再通知它本身。不得把设备门铃包成一条 KHI 控制命令。允许合并、重复或空门铃，不得靠通知次数推导请求次数。通知抑制前后都按 VirtIO 规则复查生产游标。快路径未启用时走普通退出，效果相同。外来内核更新本地逻辑 pmap、虚拟屏蔽或选择下一内部任务都无需占用控制环。

### 3.1 事件记录与休眠

每个 CPU 的事件记录占 64 B，[stamp,seq,pending,deadline,catalogGen,cpuGen,flags,z]。按 cpu 索引。宿主为唯一逻辑写者，stamp 初始为 2，先变奇、发布更新再以 release 变偶。读者两次 acquire 读到相同偶数才使用中间快照。seq 初始 1，新增唤醒事实先写实际对象，再推进序号并发提示，不可回绕。cpuGen 初始为 1，辅核首次启动和以后每次成功再启动均推进。flags 位 0 在线、1 停用中。deadline 是最近到期 tick，没有则为 MAX。

pending 位 0 控制完成，1 设备完成或配置变化，2 计时，3 虚拟核间事件，4 设备目录，5 停止，6 慢操作已结算，7 受权通道。仅作提示。位 0、1、4、6、7 缺省送 CPU 0，2、3 送给目标 CPU，5 送所有在线核。设备状态由设备维护。EventAck 用观察序号和掩码确认，只清本次已见且未再发生的来源。仍有有效条件就重新提示。observed 与当前值不同则不清任何位，返回当前快照。usedSeen 只影响位 0。虚拟屏蔽期间不丢失来源。

休眠前取序号并复查待办。承载者登记后再看本次 cpuGen、seq、解屏蔽条件、期限和召回。任何一项变化都不睡，未变化时用原本地 Notification 序号等待。宿主计时、召回和撤权与客体屏蔽独立。虚拟中断被屏蔽时必须保留真实待办，解屏蔽重新检查。边沿型设备不得用一个提示位替代完整完成记录。 控制 used 另有绝对收割计数。确认位 0 时在 p2 报告已经收割的总数，只接受单调且不大于已发布总数的值。其余情况 p2=0。宿主只对尚未收割的普通命令回复保持该位，不把 EventAck、Poll、Forget 自身的即时回复再次记为待确认业务。每次推进 used 都能唤醒等待队列进度的收割者。收割者先记录序号、重读 used.idx 后再等待，不能靠再次入环才释放旧描述符。 传入的 deadline 超过当前计数可无歧义比较的半程时拒绝，MAX 例外。Idle 是当前运行者直接提交的意图，不存在由其他 CPU 代取的 Idle 描述符。

## 4 共享控制队列

使用 [VirtIO 1.2 §2.7](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html) 的 split virtqueue。无需 PCI、MMIO 发现或另一个 virtio 管理设备。仅一条命令队列。depth=N 是描述符数，N 个 16 B 描述符，avail 有 4+2N 字节，used 有 4+8N 字节，均另按 G 保留内存。末尾的 event 字段不协商，不访问，所在页面余量留零。禁用 packed、indirect、EVENT_IDX 和通知抑制，flags=0。共享索引为小端 u16，按模 65536 计算差并检查在途上限，不能将环索引当作操作号。

- 每条命令恰有一对描述符。0≤i<N/2，head=2i，首项地址 pool+128i，长度 64，flags=NEXT，next=head+1。第二项地址为首项加 64，长度 64，flags=WRITE，next=0。used.id=head，used.len=64。初始索引为零，首个主核在初始化结束后发布 Accept。在途命令最多 N/2，不能把空闲描述符总数直接当成剩余请求数。
- 客体并行准备，短时串行分配操作号和公布链头。写数据、描述符和 avail 项后做发布屏障，再推进 avail.idx。不得先推进索引再填槽。释放发布锁后才敲门铃或等待。客体串行收割 used 并把结果按序号送给请求者。回收前不得复用头。抢占发布者不产生半项，不能借锁关宿主中断。
- 宿主同实例只有一个消费游标。先到的承载者取得短期消费权，按可用预算批量取件，建议首轮每批至多 16 条。交还前后复查生产索引和待办。若有剩余工作必须安排续办或唤醒，不得依赖再来一笔请求。设备操作、跨包等待与失效等待都在消费权之外进行。独立操作可乱序写回，used 的发布串行。按实际数据、used 元素、屏障、used.idx 的次序完成。
- 控制记录和描述符各取一次有界快照，充足校验后才提交。核验真实实例、代次、授权分支、范围、方向、资源寿命、链结构及交叠。任何混合快照都必须视作不可信输入。格式错且能安全回复时返回错误。非法索引、重用在途头、地址改变、不能安全回送时封闭本代控制队列并报告，不能向不确定地址写入。禁止从客体共享区重新读取已核准的控制字段。
- 普通命令统一限流，无每 CPU 保底槽。满时先收割、可敲空门铃、等待进展后复查。没有可用异步记录时立即返回 NoResource，不得先提交副作用。拒绝、Poll、Cancel、Forget 和收割本身不占慢记录。账本不能因普通工作耗尽而阻止清理。单个生产者无公平时限保证，须测试最慢 CPU 和持锁者遭抢占的情形。

## 5 控制命令与结果

请求 64 B，依次为 [op:u32,flags:u32,seq,target,gen,p0,p1,p2,p3]。flags=0。seq 从 1 起在该实例控制环按发布顺序连续分配，不复用。宿主按取件次序检查，旧号或跳号使队列失步并封闭。响应 64 B，依次为 [seq,status:i64,r0,r1,r2,r3,r4,r5]。表中 P 和返回值分别自 p0、r0 连续排列，未用值为零。按小端排列，成功可读取列出的 r 值，错误除明确说明外不得携带结果。这里的 seq 独立于事件 seq。

| status | 含义 |
| ---: | --- |
| 0 | 本条命令已完成，结果按表解释。设备队列的业务完成另行交付 |
| 1 | Pending，r0 为非零记录号，只在明确可慢完成的命令上允许 |
| −1 / −2 / −3 | Unsupported / Invalid / Denied，分别为未支持、字段错误、未授权 |
| −4 / −5 / −6 | Stale / Busy / NoResource，分别为代次不符、冲突、无剩余额度或记录 |
| −7 / −8 / −9 | Again / Closed / Unknown，分别为未受理可重试、已关闭、结果不可核实 |
| −10 / −11 / −12 | Fault / Cancelled / Isolated，分别为访问或设备失败、已确认安全取消、尚无排空证据 |

表中的“实例”要求 target=instance、gen=instanceGen。“设备”要求 target=device、gen=bindGen。“CPU”要求 target 为逻辑 CPU 号、gen=cpuGen，不能代替宿主身份。“记录”要求 target=记录号、gen=instanceGen。P 按顺序从 p0 填写，其余为零。未协商某项特性时对相应命令返回 Unsupported。队列建立、状态改变和复位按设备串行，权限在实际提交点重查。

| op | 名称与目标 | P | 成功结果或约束 |
| ---: | --- | --- | --- |
| 1 | Accept，实例 | selected | 返回实际 selected。主核首次且唯一执行。在第二核放行前只允许主核发布控制请求。要求 §2 的特性关系 |
| 2 | DeviceNext，实例 | catalogGen,after | 返回下一个 device,bindGen,type,transport,queues,features。after=0 起，设备号按增序。末尾全零。变更返回 Stale，从事件页取新代次重查 |
| 3 | DeviceInfo，设备 | offset | offset 为 32 的倍数，返回 configGen,validBytes,r2..r5。末四字为最多 32 B 配置，尾部零。多次读取应核对同一 configGen |
| 4 | Features，设备 | selected | 返回已协商位。必须为广告子集，不能修改运行中的设备 |
| 5 | QueueSet，设备 | packed,desc,avail,used | packed 低 32 位为队列号，高 32 位为深度。返回 queueGen。范围与方向校验见 §6 |
| 6 | DeviceState，设备 | action | 0 读，1 启用，2 复位，3 拆离。返回状态、configGen、irqCauses、irqSeq、bindGen。动作 2、3 可慢完成，Poll 使用原操作记录，设备换代不改变该记录的目标 |
| 7 | DeviceAck，设备 | irqSeq,mask | mask 位 0 队列、1 配置。只清该序号已观察的原因，返回剩余原因和当前 irqSeq |
| 8 | EventAck，CPU | observed,mask,usedSeen | 只确认合法的已观察位，返回最新 seq,pending。设备条件未清时重新置位 |
| 9 | Timer，CPU | when,period | 客体 tick，when=0 解除，period=0 单次。返回 timerGen。按原基准累进，错过多次时合并提示，客体按计数复查 |
| 10 | Ipi，CPU | bits | bits 为 u64 软件待办位，非零时合并并提示。bits=0 只查询。返回当前位与事件序号。EventAck 位 3 在观测仍有效时清除已观察集合 |
| 11 | CpuStart，CPU | entry,context | 仅对已获准且关闭的辅核。校验合法可执行入口，硬件端启动时 X0=self、X1=total、X2=逻辑 CPU 号、X3=context。托管端在对应受信承载者中交付等价逻辑入口和参数，不能改其宿主真实 PC 或线程级别。返回新 cpuGen，可慢完成 |
| 12 | Poll，记录 | originalSeq | 未终局仍返回 Pending 和同一记录号。终局复制原命令的 status 与结果，响应 seq 为 Poll 自身的序号 |
| 13 | Cancel，记录 | originalSeq | 只登记停止意愿。操作已经终局时返回成功但不改原结果。只用 Poll 读取最终事实 |
| 14 | Forget，记录 | originalSeq | 仅终局可归还，未决 Busy。归还后旧号 Stale，不能再次执行原操作 |
| 15 | Region，设备 | index | 仅物理设备，index 从 0 起，access 和 kind 遵 §2。按序返回 regionID,regionGen,gpa,bytes,access,kind。末尾全零，不返回 HPA |
| 16 | DmaMap，设备 | gpa,bytes,direction,regionGen | 取得专用范围的 mapToken,iova,bytes。direction 位 0 为设备读、位 1 为设备写。可慢完成 |
| 17 | DmaUnmap，设备 | mapToken | 停止新增访问并排空后返回，可慢完成 |
| 18 | Irq，设备 | source,action,seen | 仅物理绑定。source 是本设备内序号，action=0 查询、1 启用、2 屏蔽、3 确认。返回 seq,pending。确认须匹配 seen，使用宿主中断路径，拒绝原始物理 IRQ |

**慢结果。** 记录数首版固定为 N，按实例配额预留。可慢完成的操作在首次外部效果前持有独立记录、目标引用、originalSeq、代次和必要快照。立即在 used 交付受理结果后不能再访问原命令缓冲。记录号在实例内不复用。宿主按事实完成，提示位 6 可合并，客体重查本实例持有的记录。控制调用本身不长期挂住链。受理不承诺业务成功，Poll 可重复，Forget 前不得淘汰。无法确认副作用就保留 Unknown 和独立清理责任。队列失步或实例停止时由宿主接管未完成清理，不得重放。

**字节样例。** §2 夹具取 instance=7、instanceGen=3，op=1，seq=1，p0=0x10f。请求 8 个小端 u64 为 [1,1,7,3,271,0,0,0]，回复为 [1,0,271,0,0,0,0,0]。head=0 使用 pool 和 pool+64，used.id=0、len=64。位置由 in-flight 记录解释，后续 seq 可用另一对槽。重复 seq=1 不得再次接受。

## 6 设备、内存和通道

**设备身份。** device 从 1 递增，同一实例内不回绕。bindGen 是本次授权的唯一代次。transport 1 为 KHI 传输的 VirtIO，type 依标准（1 网、2 块、3 控制台），features 为设备特性位。2 为已批准的独占物理设备或 VF，type 为获批描述中固定的设备类型号，features 为零。3 为双向通道，type 1 表示透明流、2 表示类型化会话。4..MAX 保留。目录有变化时推进 catalogGen 并提示位 4。配置改变时推进 configGen，旧队列不能据此自动跨代。设备和通道状态为 1 已发现、2 已协商、3 活动、4 排空中、5 已移除、6 隔离。 设备的 gen、队列号和状态均绑定本代实例。configGen、irqSeq、bindGen、queueGen 首次为 1，各自在可见事件时推进且不可回绕。Features 从 1 进入 2，物理和通道均显式提交 selected=0。QueueSet 仅限 2 且目标尚未设置。1→2→3 后才准提交设备工作。复位或拆离先转 4，旧 bindGen 上拒绝新接纳，再按下文转 1、5 或 6。物理接入在准备阶段允许预建 DMA 和屏蔽的 IRQ，但不得开始设备工作。

- **虚拟设备。** 复用 [VM1 的设备协议](./HYPERVISOR_V1.md#L130)，省去 PCI 和 MMIO 寄存器。DeviceInfo 读取标准设备配置空间。Features 代替传输层特性确认。QueueSet 要求全部必要队列使用现代 split 布局，深度 2..256 的二次幂，每段在获准的独立设备数据区。队列区不得与 KHI 控制页重叠。宿主按方向、范围、用途和代次核验及固定。DeviceState 动作 1 代替 DRIVER_OK，启用前不允许执行工作。直接 Notify 通知原队列，used.idx 发布后设置对应 irqCauses 并提示位 1。DeviceAck 后检查实际状态，防止丢唤醒。
- **复位与拆离。** 先停收、屏蔽新的提示并结清旧队列工作，撤销新访问，等已发出的读取、写入和回调退出。复位成功回 1，产生新 bindGen 和新目录代次，需重新协商。拆离回 5 并从目录移除。超时不伪造成功。旧数据、迟到中断和完成不得交给新绑定。
- **物理设备。** 从既有 Provider 取得已核实的设备描述，DeviceInfo 为 [vendor:u32,device:u32,class:u32,revision:u32,regions:u32,sources:u32,groupGen:u64]。只暴露已审批的区域和 IRQ 序号，不给任意 PCI 配置写权。无可独立隔离的中断、DMA、独占组和复位能力时拒绝直通。映射前按用途从私有页转出、封闭冲突别名并排空。DMA 需要额外的域 2 根，实际粒度与方向按 0409、0304 及驱动约束核验。设备仅使用返回的 IOVA。DmaUnmap 成功前禁止重用范围。未满足条件的严格请求失败，普通接入只能选择预先获准的虚拟设备。 Region 按 0 起的 index 枚举，实际授予的 MMIO 必须落在 KHB1 的设备保留窗口内。热插拔只使用已有保留孔。DmaMap 只接受明确获批的专用数据页和匹配的区域代次。mapToken 仅对该 device 和 bindGen 有效。停用时未收到 DmaUnmap 的范围也必须由持有者排空。
- **透明流。** 通道使用两条 split 队列，0 宿主向客体，1 客体向宿主。Features=0。每个链头只含同方向数据，合计 1..65536 B。RX used.len 给有效字节，TX 仅在完整接收后回收，used.len=0。无空间就背压。半关闭时先排已接收数据，剩余 RX 以零长度表示 EOF。DeviceInfo 为 [channelGen,flags,rxLimit,txLimit]，flags 位 0、1 分别代表宿主发送、接收已关闭。控制台与专用会话不得复用未清空的数据。
- **类型化会话。** 仅接入按[Chimera §4](./CHIMERA_V1.md#L101)登记的协议，数据链承载一帧，不把透明流自动升级为有权代理。一次性回复与长期会话分开，客体整数不能冒充原生能力。

设备数据页用 GPA、作用范围及当前隐含的实例和队列绑定解释。未经明确协商不支持热增普通 RAM。独立设备数据区要先获发布，撤出时按当前映射和设备持有者的真实引用逐一排空。托管 pmap 只维护逻辑决定，通过服务现有映射接口让实际用户翻译生效。硬件客体则自行写一级表。

## 7 故障与验收

| 用例 | 必须观察到的事实 |
| --- | --- |
| 同一组 KHB1 字节给两种适配器 | 区域、CPU、特性和命令结果一致。截断、表项相交、保留位、重复编号、错误代次在启用前失败 |
| 多生产者发布 | 发布前抢占、门铃合并、最后一笔交接、65535 到 0 回绕、乱序完成均不丢项。未发布的槽对消费方不可见 |
| 满环 | 令控制环所有槽和全部慢记录繁忙。Yield、Idle、独立块队列通知、完成中断和宿主强制召回仍可推进。Poll、Forget 和拒绝不需要新慢记录 |
| 归还与唤醒 | 一个 CPU 不能凭控制命令替另一个归还。登记前后各插入一次事件，屏蔽再解除，确认无漏醒和无自唤醒死循环 |
| 通知与撤销 | 禁用与启用硬件快路径各测。通知只产生一次设备动作，数据写完再发布 used。复位、迟到完成和物理拔除不能污染新代 |
| 托管与硬件一致性 | 相同内核适配源码使用同一批控制测试和设备载荷。记录实际执行级别、控制序号、真实归还、计费与排空证据。仅用户态管理器启动不能代替客体启动 |

参考 [Xen 当前 CPU 的主动让出与等待](https://github.com/xen-project/xen/blob/RELEASE-4.20.0/xen/include/public/sched.h#L43-L56)、[Linux 设备队列直接通知](https://github.com/torvalds/linux/blob/v6.18/drivers/virtio/virtio_mmio.c#L264-L280)、[L4Re 执行与恢复](https://l4re.org/doc/group__l4__vcpu__api.html)。以上为设计依据，Glenda 的编码与授权以本文为准。
