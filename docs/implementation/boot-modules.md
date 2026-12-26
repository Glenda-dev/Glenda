# 树内启动模块装载与调用规范

本文补充[构建规范 §7](../design/BUILD_SYSTEM_V1.md)和[核心规范 §4、§6、§9](../design/RUST_VERIFIED_CORE_V1.md)。RV64、ARM64 和 AMD64 共用下述树内产品。它们都在启动 CPU 上同步调用经过批准的内核特权代码。

| 产品 | 模块集 | 验签后的路径 |
| --- | --- | --- |
| UEFI 诊断（含 base） | execution 与 virtio-blk 各自可缺省，无绑定 | [leaf.rs](../../kernel/arch/src/leaf.rs) 逐个装入、调用、擦除，然后返回启动流程 |
| Alpine 常驻 | 全部 24 个角色和 27 条显式绑定 | 检出 linux-persona 后直接进入 [resident.rs](../../kernel/arch/src/resident.rs)，共同驻留至关机 |

两条路径共用文件装载器，常驻产品跳过逐个诊断。诊断命令的 `--disk target/alpine` 只为测试挂上根盘。选择常驻产品要使用 `*-alpine` 配置。两者都没有开放用户模式模块、第三方二进制或异步回调。

## 容器和身份

通用镜像在 GPT 的 FAT32 ESP 中提供每架构一份原生 EFI 入口（`EFI/BOOT/BOOTX64.EFI`、`EFI/BOOT/BOOTAA64.EFI`、`EFI/BOOT/BOOTRISCV64.EFI`）、一个内核 FatELF 和每个模块各一个 FatELF。单目标镜像使用相同的格式，容器只含该目标。目录与启动顺序见[启动说明](../../boot/README.md)。

- [FatELF v1](https://raw.githubusercontent.com/icculus/fatelf/HEAD/docs/fatelf-specification.txt) 的记录按 machine 严格递增，62 为 AMD64，183 为 AArch64，243 为 RV64。记录和内部 ELF 的 machine、OSABI、ABI version、字宽和字节序须一致。容器头 8 字节，后跟 1 至 3 条 24 字节记录。模块切片至少 64 字节、4 KiB 对齐且互不重叠，末片抵达文件尾。
- 首主体的 `boot.index` 是只读 BootModule 1，kind 为 2。kind 为 1 的其余模块按名称排序，id 从 2 递增，连同完整容器交付。文件名由字母 m、七位十进制 id 和后缀 .fat 组成。每个文件独占物理页，填充不计入有效字节，尾部清零。
- [UEFI loader](../../boot/loader/src/index.rs) 从 `Glenda/` 读取至多 1 MiB 的非空 JSON 索引，要求 version、abi、revision 分别为 1、1、7，kernel 为 `kernel.fatelf`，最多 127 个模块。它核对完整内核及模块容器的 SHA-256，选择本机内核，携带模块文件和索引。它接受 kernel 或 user 标签并解析可选的批准字段和绑定结构，执行资格由首主体另验。
- 首主体检查文件的只读、不可执行映射及物理范围。[Approval::verify](../../runtime/module/src/lib.rs) 核对实际模块数、版本、文件名、连续 ID、严格递增的已知名称和 kernel 模式，拒绝未知字段。空产品也须验签。`GLENDA:APPROVED` 仅表示目录获批。每次 load 还须按 ID 重算整份模块容器摘要并验证切片。任何环节失败均停止该启动路径。

## 批准记录

宿主首次构建在 `target/host/keys/module.seed` 创建 32 字节随机开发种子，文件仅所有者可读写。一次完整装配只使用该工作区密钥。内核只接收十六进制公钥，由 `GLENDA_MODULE_PUBLIC` 传给编译器。不要提交、分发或把种子放进镜像。删除目标目录后新建的密钥要求重建内核与批准记录。日常替换模块使用原公钥，无需将任何模块内容或摘要链接到内核。

[装配器](../../tools/xtask/src/media.rs) 用 [approval.rs](../../tools/xtask/src/approval.rs) 签名，在写盘前复用目标验证器逐架构试装每个模块，并回读 ESP。双架构输入的 profile、模块集和绑定配置必须相同。`boot.index` 的 approval 为 64 字节 Ed25519 签名的小写十六进制。宿主和目标使用 ed25519-dalek，目标执行 verify_strict。签名对象由 [message](../../runtime/module/src/lib.rs) 生成，固定为 160 字节，初值全零。下表使用左闭右开区间，域字符串为 ASCII，所有摘要均为原始 32 字节 SHA-256。

| 字节范围 | 诊断 | 常驻 |
| --- | --- | --- |
| 0..62 | `Glenda/1/7/kernel/execution/virtio-blk` 补零 | `Glenda/1/7/kernel/resident-v2` 补零 |
| 62..94 | 完整 kernel.fatelf 摘要 | 完整 kernel.fatelf 摘要 |
| 94..160 | 94..127 为 execution，127..160 为 virtio-blk，各为存在字节 1 加完整容器摘要，缺席则 33 字节全零 | 94..126 为模块集合摘要，126..158 为绑定摘要，158..160 保持零 |

常驻模块集合按下表文件 ID 顺序依次拼接每项的单字节名称长度、名称原始字节、完整容器摘要，再计算 SHA-256。诊断产品的文件 ID 只按实际存在的名称重新编号。常驻槽号 h 由 [ROLES](../../runtime/module/src/resident.rs) 固定，槽 0 留给宿主机制，和 BootModule ID 各自独立。

| ID | 角色 | h | ID | 角色 | h |
| --- | --- | --- | --- | --- | --- |
| 2 | communication | 11 | 14 | storage | 5 |
| 3 | console | 7 | 15 | system | 17 |
| 4 | device | 18 | 16 | time | 14 |
| 5 | domain | 20 | 17 | unix-files | 9 |
| 6 | event | 21 | 18 | unix-process | 8 |
| 7 | execution | 1 | 19 | unix-socket | 13 |
| 8 | ext4 | 3 | 20 | unix-terminal | 10 |
| 9 | linux-persona | 16 | 21 | unix-wait | 12 |
| 10 | memory | 2 | 22 | vfs | 4 |
| 11 | network | 15 | 23 | views | 24 |
| 12 | partition | 22 | 24 | virtio-blk | 6 |
| 13 | resource | 23 | 25 | virtio-net | 19 |

### 常驻绑定摘要

[配置解析器](../../tools/xtask/src/config.rs) 按 [glenda.resident@1.0.0](../../interfaces/resident/gate.idl) 的协议、rights 和适用的 only 约束解析每条显式绑定。`调用者/提供者` 必须连到 `提供者/resident`，接口名取提供者的 UpperCamelCase。宿主把解析出的端口、提供端、版本化接口、方法列表和 schema 摘要用 `serde_json::to_vec_pretty(&plan.connections)` 序列化。原样保存的 `bindings.json` 是宿主旁文件，其逐字节 SHA-256 写入 `boot.index` 的 `bindings.catalog`。ESP 只随索引携带 catalog 和 routes，目标无需读旁文件或重新编译 IDL。

`bindings.routes` 严格按 LINKS 的调用者、提供者槽号排序，每条为三个 u64 字 `[from,to,mask]`。方法 n 置第 n 位，范围 1..63，位 0 保留，掩码不得为空。下表展开全部 27 个方向，各行的每个目标各占一条。

| 调用槽 | 提供槽 |
| --- | --- |
| 4 | 3 |
| 5 | 6 |
| 9 | 4、8、10、11、13、24 |
| 10 | 7 |
| 12 | 9、14、21 |
| 13 | 15 |
| 15 | 19 |
| 16 | 1、4、8、9、10、12、13 |
| 17 | 18、20、22、23 |
| 24 | 8、13 |

绑定摘要为对解码后的 catalog 追加 27 × 3 个小端 u64 后计算的 SHA-256。两端都固定校验 17→18、20、22、23 的掩码依次为 `0x1e、0x3e、0x1e、0x7e`，5→6 为 `0x70`，15→19 为 `0x2e`，10→7 为 `0x1c`。其他边也受签名覆盖。运行期还要与[管理服务签发的权限](management.md)逐条精确匹配。

这套批准机制信任运行中的内核、UEFI 装载过程和工作区。内核验签使用索引中的内核摘要，完整内核文件由 loader 核对。这里没有固件到内核的 Secure Boot 信任链或防回滚机制。

## ELF 和映射

1. 模块使用 ELF64、小端、System V、ABI version 0、ET_DYN 和本机 C ABI。构建器要求 `glenda_entry` 为唯一动态导出，不链接主机 libc。RV64 采用 rv64imac/lp64，AArch64 限制为通用寄存器。启动器可识别 GNU 标记的容器，树内执行配置只接纳 System V。
2. 最多 32 个程序头、8 个 LOAD，每模块跨度至多 2 MiB。LOAD 的文件范围有效，文件长度不超过非零内存长度，p_align 为不超过 4096 的二次幂，偏移和 VA 的页内偏移相同。以 p_vaddr 为相对偏移，页向外取整后仍须互不相交。新页清零再复制文件字节。
3. 仅 R、RX、RW 三种权限。入口在有文件内容的 RX 段，AArch64 按 4 字节、RV64 按 2 字节对齐。没有解释器、动态依赖、TLS、构造函数、可执行栈或惰性绑定。启动函数不能保留 TLS、借用、回调或后台工作。
4. 可选的 RELA 表必须在只读页，24 字节一项，最多 4096 项。仅接受本机 R_AARCH64_RELATIVE 或 R_RISCV_RELATIVE，符号索引为 0。目的按 8 字节对齐、严格递增并完全落在 RW 页。非负加数指向模块已映射页。目标写入 `base + addend`。execution、virtio-blk 和 virtio-net 的构建脚本进一步要求零重定位。

## 诊断产品

1. 首主体先在普通地址空间的专用 RW/NX 暂存区装入。平台创建临时翻译根，映射运行所需的内核、返回栈、诊断串口、各段和带保护页的 128 KiB 独立栈。块驱动诊断可以额外取得下述 MMIO 和数据窗口。临时根不保留暂存区可写别名。同步指令缓存与翻译，进入受信函数。该执行模式具备内核特权，只适合已审核代码。
2. 退出时先离开专用栈，再切回原根并完成本地失效，清零临时页表、栈和整个映像，最后发布卸载结果。只读文件与运行映像分离，当前仍保留前者。调用 `0402 ModuleRelease` 回收其物理页属于另一操作。其他 CPU 上线后禁止沿这条临时路径再次装载。

### 诊断调用约定

C 入口签名为 `uint64_t glenda_entry(uint64_t reason, uint64_t argument)`。调用同步返回，两项参数均以整数按值传递。未知 reason 返回 0。诊断只发出 reason 1 和 2。reason 1 无需访问附加窗口。reason 2 仅限下表的树内诊断环境，传入 DMA 总线地址，不产生可转授的能力。

| 角色 | reason | 参数与结果 |
| --- | --- | --- |
| execution | 1 | 输入 64 位可运行位图。返回最低置位的从 1 开始的序号，空集为 0 |
| virtio-blk | 1 | 输入设备提供的特性位。缺少 VERSION_1 返回 0，否则返回驱动支持的子集 |
| virtio-blk | 2 | 首个 DMA 页的总线地址。空槽返回 0，读取并复位成功返回 1，其他值为失败 |

### 块设备启动诊断

在本仓库的 QEMU virt 测试机上，EFI 按设备树兼容标识和寄存器范围查找固定的第 0 个 VirtIO MMIO 槽。RV64 寄存器物理地址为 `0x10001000`，ARM64 为 `0x0a000000`。ARM64 要求 `dma-coherent`。设备树出现 `iommus` 或 `iommu-map` 时不启用这条路径。该页使用设备属性，排除在 BootGet 授权目录之外。ARM64 的单页覆盖相邻槽，诊断只访问前 512 字节，测试机保留同页的其他槽。

Q35 的第 4 号 PCI 设备使用现代 VirtIO 块控制器。UEFI 校验配置空间和 BAR4 布局。内核为诊断驱动复核物理地址、16 KiB 对齐、四页长度、MMIO 类型、设备属性和 RW/NX 权限。映射位于 `0xffffffffe1c00000`，与网卡和 APIC 分离。缺少此设备时不创建块授权。

只有批准的块驱动例程获得临时设备映射。virt 使用 `0xffffffffe1000000` 的 MMIO 页。三个架构统一使用 `0xffffffffe1001000` 和 `0xffffffffe1002000` 存放队列和数据，均不可执行。两个物理页连续、独占、清零，取自 CorePool，在关机前不回收，独立于可清零的模块区。QEMU 测试总线使用一致内存和直连地址，未声明 IOMMU 隔离。驱动不取得普通内存池的映射。这里信任同特权模块和虚拟设备。

驱动协商现代 VirtIO、建立深度为 32 的 split ring，提交偏移 0 的一次 4096 字节读，检查完成长度、状态和 cookie，确认复位后返回。核心对整页计算 SHA-256。开启 `--disk target/alpine` 时，验收器要求 `GLENDA:BLOCK_READ` 与宿主从已校验根盘独立读取的首块摘要一致，随后才接受卸载标记。错误码 2 到 4 分别表示 DMA 参数、魔数和设备身份错误，5 表示复位失败，6 到 13 表示提交、通知、超时、完成格式、I/O、不支持、cookie 和设备就绪错误。其他初始化失败返回 16 加 StartResult 编号。失败会终止启动。

## Alpine 常驻产品

### 固定内存与 DMA

启动 CPU 从匹配的普通 FREE 授权取 2 MiB 对齐的起点 A，确认其后至少容纳 544 MiB 且直映不越过内核。宿主以 `INITIAL.admit(handle, 0x210)` 固定授权。下表为相对 A 的 MiB 偏移，虚拟地址列只写低 32 位，高 32 位均为 `0xffffffff`（直映除外）。预留空间含空槽与间隙，不能据此推导可访问范围。

| 偏移 | 用途 | 运行地址或布局 |
| --- | --- | --- |
| 0..256 | 块 DMA 卷 | `a0000000`，256 MiB |
| 256..320 | 模块映像 | `d0000000 + ID × 2 MiB`，物理槽也按 ID 偏移，只映射 LOAD 页 |
| 320..336 | 每角色控制页和栈 | `e4000000 + h × 512 KiB`，物理槽也按 h 偏移 |
| 336..368 | 临时页表池 | 宿主直映，32 MiB |
| 368..376 | 同步数据和脏页记录 | `e2000000` 起 4 MiB，紧随 3 页元数据 |
| 376..384 | 块队列和控制 | 起始两物理页分别映射至 `e1001000` 和 `e1003000` |
| 384..512 | [VM](../../kernel/arch/src/vm.rs) 监督态窗口 | `c0000000`，前 2 MiB 元数据，后 126 MiB 页帧 |
| 512..544 | 附加区 | `c8000000` 起，unix-files 使用前 16 MiB、network 接着使用 8 MiB、virtio-net 从 A + 536 MiB 取得 2 MiB DMA 区 |

每槽 128 页，第 0 页为 512 个 u64 的控制页，第 1 和 127 页不映射，第 2 至 126 页为向下增长的 500 KiB 栈，入口 SP 为槽末减 4096。控制页和栈均 RW/NX。宿主通过直映暂存各文件，发布 RX 段，检查角色齐全，复制认证路由，然后切换到常驻根，撤去暂存别名和启动文件映射。栈、控制页和借用规则由同特权代码共同遵守，共用的监督态映射无法隔离恶意模块。

设备使用 QEMU 一致性直连 DMA，MMIO 页须符合启动记录中的物理地址、设备属性和 RW/NX 标志。[设备绑定](management.md)成功后，宿主用块 op 3 传队列总线地址 A + 376 MiB。独立块控制页的第 0 至 3 字依次为卷总线地址 A、卷大小、请求长度和时钟频率。op 4、5 读写卷内偏移，6 刷新，7 复位。网卡使用独立的物理 DMA 区。这里没有 IOMMU 隔离，也没有按角色切换硬件访问域。

### 私有同步调用

入口仍是 `uint64_t glenda_entry(uint64_t op, uint64_t argument)`。一般服务的 argument 为本角色控制页地址。页内网关遵循本机 C ABI，形式为 `u64 gate(u64 h, u64 op, u64 a, u64 b, u64 c, u64 d)`。IDL 只描述服务绑定可达的方法。例如 UnixFiles 方法 4 传 `(fd, count, 0, append_flags)`，方法 19 传 `(fd, count, offset, append_flags)`。未用尾参填零，主结果按原始寄存器传回，负值按二补码解释。调用者暂停并同步转借数据窗口，返回后不得继续持有下游借用。

| 控制页字下标（含两端） | 常规含义 |
| --- | --- |
| 0、1 | 网关地址、ELF machine |
| 2、3 | 数据窗口基址和上限 |
| 4..7 | a 至 d。下游回复可覆盖第 7 字，嵌套调用前先保存输入 |
| 8..18、26..30 | 嵌套调用从上游复制的补充字段，可按角色改写 |
| 19、20 | 部分角色的墙钟秒数和专用字段 |
| 21、22..25 | 宿主选择的用户上下文槽和四字身份 |
| 31 及以后 | 按角色定义。ext4、storage 在 31 取得附加元数据地址，管理服务从 32 保存状态 |

嵌套进入 vfs、unix-files 时还复制第 160 字及其指定的至多 64 个后续字。除 execution、storage 和 virtio-blk 外，嵌套返回会将第 7 至 18 字复制回上游。ext4 用第 0、1 字接收卷地址和大小，storage 在 26、27 取卷，两者第 20 字均指向脏页记录。unix-files 在 32、33 取附加区，network、virtio-net 在 26、27 取各自区域，后者在 28 取 DMA 地址。linux-persona 另通过第 32 字起的架构现场与宿主交换寄存器。

execution 和 virtio-blk 直接接收 a。storage→virtio-blk 由宿主把 b 写入块控制页的长度字段。memory 由 [Pages](../../kernel/arch/src/pages.rs) 在本核屏蔽中断、持有 VM 独占锁时直接进入，使用专用控制页和栈，无普通网关或借用。op 1 登记代次、页数、物理起点和字节数，2 租用，3 返还，4 核账结束。Go 选择页帧，宿主按至多 64 个键分批处理，第 5 字为批量，第 8 字为余量，第 9 字起为键。

宿主按当前 owner 验权，active 位图防止同一角色递归占用栈。拒绝权限返回 -13，重复进入返回 -35，直接调用不存在的入口返回 -38。system 的四条启动边可由已签名策略直接放行。其余普通边须命中运行期方法表。宿主直接进入服务的路径另计，例如 vfs→ext4 的方法 6 至 14、17、19、20 在转发前由宿主调用 storage 方法 3，失败即中止转发。

槽 0 的机制调用单独按调用者和 op 限制，不计入 27 条绑定。linux-persona 可用 1–7、10–20、22–25、27、29（27 仅 RV64 实现，29 管理 SysV 共享页、检查 mremap 并比较共享 futex 页的租约），storage 可用 26，console 可用 8、9，unix-terminal 可用 7，unix-files 可用 10、21、28（28 仅读取当前地址空间的映射统计），views 可用 7、20，time 可用 7、12，network 可用 7、10。用户地址的读写经过 VM 与借用范围检查，网关不直接解引用用户指针。

### 启动、退出与公开契约

1. [system](management.md) 建立启动代次。VM 登记页池并固定零页，宿主打开 console，依次确认块设备、网卡和 256 MiB 根盘容量。
2. 宿主每次读 4 MiB 填满卷，调用 storage 回放日志，调用 vfs 挂载并核对根 inode 2。system 发布环境后才能进入 linux-persona。宿主在用户现场和同步模块之间切换，将系统调用、定时器、未处理的故障或异常交回 persona。
3. storage 的宿主入口 1 用于挂载前回放，2 用于干净关闭，3 在修改前检查容量，4 在仍挂载时同步全部数据和元数据。Persona 的机制调用 19 进入操作 4，最终退出用操作 2 清除磁盘恢复标志。正常退出记录 `GLENDA:SYNC_STATS`，统计显式检查点调用、成功的设备刷新及各类驱动耗时。具体顺序见[日志说明](journal-performance.md)。
4. 正常退出先停定时器、执行最终检查点，依次尝试复位网卡与块设备、挂断 console。确认设备排空且会话成功才销毁用户根，归还含零页在内的租约并核账，调用 system 回收并清空方法表，记录 `GLENDA:MEMORY_RETURNED` 与 `GLENDA:ENVIRONMENT_REAPED` 后关机。
5. 启动失败时按实际已进入的阶段停止设备，某项失败仍尝试其余独立停止步骤。Persona 尚未启动且设备停止、租约与管理回收均成功时记录 `GLENDA:BOOT_ABORTED`。排空失败、用户根仍可能存活或初始化不完整时以失败结束，不能据此认定物理页可复用。成功关机也没有逐个卸载常驻映像、释放整块固定授权或通过 0402 归还启动文件。

上述入口、地址、槽号和网关是树内私有 ABI。公开 GBI1、GIC1、GST1、Invoke 和 IDL 布局保持原样。此路径没有为各模块通过 040A 登记独立受信线程、通过 040B/040C 建立及取得受限窗口，或通过 0522 和正式 CPU 许可启动服务。它也没有建立各自的长期 CSpace、公开 IPC 的 TX/RX、设备 IRQ 与隔离域、跨核排空或在线热卸载协议。

## 复核

从仓库根目录运行，准备相应交叉工具链、QEMU、EDK2 和镜像工具。先构建两个空产品供诊断镜像比对。

```sh
cargo test -p glenda-module -p glenda-build
cargo xtask --config riscv64-uefi-base build
cargo xtask --config aarch64-uefi-base build
cargo xtask media riscv64-uefi aarch64-uefi --test
python3 tests/boot/media.py --negative
```

media.py 检查 GPT、两份固件入口、容器与切片，并比较空产品与双模块产品的内核 ELF。篡改正文应由 EFI 拒绝，篡改签名应由首主体拒绝。常驻产品单独构建并测试。

```sh
cargo xtask media riscv64-alpine aarch64-alpine
python3 tests/boot/bindings.py
```

bindings.py 默认读取 `target/image/glenda-alpine/release/universal`，可用 `--image 目录` 指定另一份通用镜像。它在副本中分别改动 catalog、删去一项 VFS 方法、扩大块驱动掩码。两架构均应在 ENTRY 后、APPROVED 前失败，前两项报 `unapproved module catalog`，最后一项报 `invalid privileged method set`。这些是拒绝测试。准备两架构 Alpine 根盘后可用 `cargo xtask media riscv64-alpine aarch64-alpine --test --disk target/alpine --live` 复核正常启动。
