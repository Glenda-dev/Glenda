# Glenda 冻结文档索引

当前设计基线 · 2026-12-26 · 仅保留各规范现行版本

| 文档 | 负责的内容 |
| --- | --- |
| [设计总纲 v1.0](./ARCHITECTURE_V1.md) | 七项设计理念 |
| [构建系统 v1.0 修订 2](./BUILD_SYSTEM_V1.md) | 构建入口、预设、startup、完整多 ISA 交付、单片开发镜像与验收 |
| [项目组织 v1.0](./PROJECT_ORGANIZATION_V1.md) | 官方单仓库、工程聚合、依赖方向、测试与验证目录 |
| [开发风格 v1.0](./DEVELOPMENT_STYLE_V1.md) | Rust、C++、Go、文档语言和提交风格 |
| [Rust Verified Core v1.0 修订 10（ABI 1）](./RUST_VERIFIED_CORE_V1.md) | 147 个方法，硬件 VM、GPA 复制、中断、唤醒和可选快速通知，保留 7+2 对象与既有 ABI |
| [Glenda IDL v1.0 修订 4](./IDL_V1.md) | 库、值编码、能力与借用、长期授权交接、三语言绑定 |
| [模块二进制 ABI、动态装载与自举 v1.0](./MODULE_ABI_V1.md) | 双态 FatELF、ET_REL 与 ET_DYN、运行库表、首次启动、在线装载与卸载 |
| [原生应用 ABI v1.0](./NATIVE_ABI_V1.md) | 四架构启动头、B2 代理、Memory、Execution、Port、AsyncFile，4 个库、8 个协议、42 个方法 |
| [C++ 驱动框架 v1.0](./CPP_DRIVER_FRAMEWORK_V1.md) | Unicorn、提供者关系、设备授权、I/O、停止与解绑 |
| [内核态 Go 运行时 v1.0 修订 3](./KERNEL_GO_RUNTIME_V1.md) | Rust 运行时、Go 编译契约、并发、GC、暂停进展与卸载 |
| [单机系统服务 v1.0 修订 3](./SYSTEM_SERVICES_V1.md) | 八个执行体包、五个 Unix 包、提供者、启动次序与透明 Loan |
| [Persona 插件与 Linux v1.0 修订 3](./PERSONA_LINUX_V1.md) | 统一插件框架、唯一 Linux 实现、ELF、线程、信号和返回 |
| [原生 Unix 服务协议 v1.0 修订 3](./UNIX_PROTOCOL_V1.md) | 七个 Unix 协议共 175 个方法，另列 20 个 Linux 扩展入口 |
| [Linux 调用逐号矩阵 v1.0](./LINUX_SYSCALL_MATRIX_V1.md) | 385 个名称，712 个 Sentry 架构条目，Linux 版本与额外 ISA 对照 |
| [Alpine 验收 v1.0](./ALPINE_ACCEPTANCE_V1.md) | 从 virtio-blk 上的 ext4 到 OpenRC、联网、签名安装与重启 |
| [Portal v1.0 修订 1](./PORTAL_V1.md) | 双通路、56 B 帧头、受权会话、服务交付、传输区、迁移命令准入 |
| [多机控制面 v1.0 修订 1](./CLUSTER_CONTROL_V1.md) | 成员、授权、交接与持久化，34 个控制命令和三节点验收 |
| [原生进程与线程跨节点迁移 v1.0](./NATIVE_MIGRATION_V1.md) | 同 ISA 移动与撤离、可选 POSIX、10 个等待方法、12 个新增控制命令、14 类状态记录 |
| [原生用户态运行库与线程 API v1.0](./USER_RUNTIME_V1.md) | 应用动态装载、Images、Threads、Signals，3 个协议、17 个方法和 9 组权限 |
| [原生 libc 与 pthread v1.0](./LIBC_POSIX_V1.md) | musl 1.2.6 移植、任务视图、同步、退出、受检多线程 fork 及信号 |
| [Native Nginx 验收 v1.0](./NATIVE_NGINX_ACCEPTANCE_V1.md) | 原生源码构建、共享 libc、epoll 与 eventfd、两种发送模式和三节点撤离 |
| [通用 Hypervisor v1.0](./HYPERVISOR_V1.md) | AArch64 VM1、原厂 Linux 直接引导、二阶段、GICv3、PSCI、VirtIO-MMIO 与硬件验收 |
| [Kernel Hosting Interface v1.0](./KHI_V1.md) | KHB1、4 个直接入口、单控制队列、18 条控制命令、设备和通道传输 |
| [Chimera v1.0](./CHIMERA_V1.md) | 6 个协议、24 个方法、环境和实例、KHP1、双态管理、托管式共内核与清理 |

**当前范围。** 单机仍是实施基线，官方单仓库的每份预设选择一个运行 ISA。正式镜像保留完整四片核心及获选模式的多片模块。只有显式 `--dev-slice` 可生成单片开发镜像。系统服务只用 Go，C++ 负责驱动，Rust 负责机制和语言运行时。三节点计划撤离依赖 Portal、多机控制面与原生迁移联合规范。多机通信只新增 Portal 服务，glenda.wait 由现有服务提供。纯原生与可选 POSIX 应用分别验收。原生 Nginx 源码构建与原厂 Linux Nginx 二进制独立验收。跨 ISA 编译和恢复、ext4 与 TCP 内部状态完整编码、自动容灾组和第三方 SDK 另行设计或验收。可选的本机虚拟化由 Chimera 管理，原厂 Linux 客体与 Linux Persona 各自验收。冻结记录设计，未声明已有可运行内核或集群。

**阅读顺序。** 总纲只述理念，各领域按对应分文档实施。当前核心为修订 10，构建为修订 2，IDL 为修订 4。每个主题只维护一份现行规范。跨文档引用以本索引所列文件为准，具体能力仍按对应条款核对修订和特性位。首轮兼容层只交付 Linux Persona。原生应用直接使用[原生 ABI](./NATIVE_ABI_V1.md)。原生 libc 的交付范围由本次用户态规范确定。其他 Persona、容器阶段和第三方 SDK 另行处理。未决提案保留在[设计讨论稿](../../DESIGN.md)。

**模块装载。** 先看[交付范围](./BUILD_SYSTEM_V1.md#L159)，再看[装配记录与索引](./MODULE_ABI_V1.md#L58)、[自举](./MODULE_ABI_V1.md#L207)与[卸载](./MODULE_ABI_V1.md#L250)。[核心 §22](./RUST_VERIFIED_CORE_V1.md#L1300)在协商特性位 10 后扩展 040A 的 P2、P3。设备和借用窗口另验位 7。旧调用者仍传两个零。模块文件无需由机制核心解释。

**嵌套 Direct Call。** [核心 §20.3](./RUST_VERIFIED_CORE_V1.md#L1157)规定逐跳验权、整链计费和后进先出恢复。[运行时 §4.3](./KERNEL_GO_RUNTIME_V1.md#L91)按栈余量、帧容量和运行约束逐跳准入，不设固定 ABI 深度。[IDL §5.1](./IDL_V1.md#L116)规定内层失配如何返回。[系统服务 §5.1](./SYSTEM_SERVICES_V1.md#L150)给出混合调用的预算示例。Direct Dispatch 保留同核交接，原生 [Endpoint.Call](./RUST_VERIFIED_CORE_V1.md#L1097)、ABI 1 和线路编码不变。

**共享来源。** 特性位 9 表示 040D、0105、0106 和受限路径支持，位 5 仍限启动时核验过的真实共享一致区域。QEMU 仿真不构成实机证据。共享页不能充当普通 RAM 或核心对象。

**多机互通。** [Portal 修订 1](./PORTAL_V1.md)和[控制面修订 1](./CLUSTER_CONTROL_V1.md#L231)配套[原生迁移 v1.0](./NATIVE_MIGRATION_V1.md)。先核对成员资格、节点连接和授权，再按[移动顺序](./NATIVE_MIGRATION_V1.md#L19)、[控制命令](./NATIVE_MIGRATION_V1.md#L242)与[状态记录](./NATIVE_MIGRATION_V1.md#L293)实施。分别执行[原生验收](./NATIVE_MIGRATION_V1.md#L343)和[多机验收](./CLUSTER_CONTROL_V1.md#L195)。修订由配置核验，现有 B2、核心方法号、Unix 同步签名和 IDL 文法不变。

**普通应用与 C 运行库。** 先读[原生启动](./NATIVE_ABI_V1.md#L16)与[用户态接口](./USER_RUNTIME_V1.md#L50)，再读[libc 适配](./LIBC_POSIX_V1.md)和[Native Nginx 通过条件](./NATIVE_NGINX_ACCEPTANCE_V1.md#L51)。glenda.runtime 由既有服务承接。普通应用允许动态链接和 dlopen，dlclose 保留库至退出或映像替换。驱动和系统模块保持独立装载及真正卸载规则。原 Unix 服务文档中的单机范围不替代本次原生 C 绑定。

**虚拟化和 KHI。** 先核对[核心 §23–24](./RUST_VERIFIED_CORE_V1.md#L1319)与 [VM1 引导](./HYPERVISOR_V1.md#L30)，再按 [KHI 直接入口](./KHI_V1.md#L67)、[控制命令](./KHI_V1.md#L100)和 [Chimera 管理协议](./CHIMERA_V1.md#L39)实现。位 11、12 分别协商硬件 VM1 与通知优化。普通 Linux 不启用 KHI，可信共内核按 [K34–K35](./CHIMERA_V1.md#L141) 复用受信服务和用户线程。审查采纳情况见[讨论稿 §47](../../DESIGN.md#L5557)。

## 文件校验

按原始字节计算，索引自身不参与校验。

| 文件 | SHA-256 |
| --- | --- |
| `ARCHITECTURE_V1.md` | `3732de6a0d708bd8eac28c820b5b6985e3bf39cf8a1b2dd06bc1a1f21b4a376e` |
| `BUILD_SYSTEM_V1.md` | `951c9670a0897b117071c61c93e23fadbaac1ada5f3edb0bb52ef1382045cc42` |
| `PROJECT_ORGANIZATION_V1.md` | `da057b14dee244f8cffe6ac3d64f581670223e0878eacc7eeb6b80f99c019c34` |
| `DEVELOPMENT_STYLE_V1.md` | `c16c544cfa9e5981fbb9d9d04500e44679d2e4459e8414487b57db63c51657a9` |
| `RUST_VERIFIED_CORE_V1.md` | `7888de544c9a226560aaaf3fdcbc44767cdc14b21b37e4a9a9408cc8e7bf1413` |
| `IDL_V1.md` | `72b3f5d153399fe35d32b5fbd1d64fbdbcebe3907b490c73db5dc26c06b4fd8b` |
| `MODULE_ABI_V1.md` | `100635df6023707fa48118d7a940d0ac1196335f8695a78b91024324cb32a72a` |
| `NATIVE_ABI_V1.md` | `90303f5410738b1fd6bf13a463623e30779250cf94998b1a44f6de08d723b2dd` |
| `CPP_DRIVER_FRAMEWORK_V1.md` | `6b9d5cabb0d14f25548b30f5bdaee460389736936ec8ff2c7f85bde2673fe8b9` |
| `KERNEL_GO_RUNTIME_V1.md` | `b6cf388ee46760ad2926405588788c707b4712fd76e4f3c4f908270e45d7a7be` |
| `SYSTEM_SERVICES_V1.md` | `49a478ea6250753cc6c53e36df3dfb0652654c598899c489988bbe3a1c512272` |
| `PERSONA_LINUX_V1.md` | `d1dd180793aa7786849eef9f64c71e26d253243c435221c60fd15b05d4ba952f` |
| `UNIX_PROTOCOL_V1.md` | `8799432ab9c1a743b2bf816be613f653193885be012f28a2fdd651893c1fee9e` |
| `LINUX_SYSCALL_MATRIX_V1.md` | `fc58862b17929eacc40f1942999a8ce3595b7f0dfed34b5993ef79fd7777da64` |
| `ALPINE_ACCEPTANCE_V1.md` | `d081a5d51938c3d0891c4ecb2abc9e8a3c01c0a1f6131e15b83cbda0e510f627` |
| `PORTAL_V1.md` | `ad3018b912fef93cf01a8a33905d586a5d49a5e2c0d6b3e118cb4926ea5fe0ff` |
| `CLUSTER_CONTROL_V1.md` | `d184c4f97b3ad67d01c77d11869feeae59905da709c2fd5d35842aef539c7b96` |
| `NATIVE_MIGRATION_V1.md` | `d042443cbdd3948e89cd2c90f4c4d59e3b7ee132d46b2649cb5e7a268473c82f` |
| `USER_RUNTIME_V1.md` | `da88db15812b1592e0a6d9416f218fd535e333238df129d06962ada8c166f6f6` |
| `LIBC_POSIX_V1.md` | `1a94ca5678196352abe957effb96150d79026a12b7fd665c49244037bd9e0b6a` |
| `NATIVE_NGINX_ACCEPTANCE_V1.md` | `a7fd639a2ec89c5d8f0c20702c5ec2916e402e21532a8e728c5737073203f622` |
| `HYPERVISOR_V1.md` | `9be396e310fdc1f2197661df86707d00fcbeef05b5a966c07f473be0e7b6f606` |
| `KHI_V1.md` | `680697149f766c6a402c4fe1f52dd29a954058e3132dde1c6aecb4c2f56d0822` |
| `CHIMERA_V1.md` | `e4fa90fb0ae30ba61714478227f09a5f6e8b1f8081e809053a249f3e0b029d99` |
