# Glenda 冻结文档索引

当前设计基线 · 2026-12-25 · 仅保留各规范现行版本

| 文档 | 负责的内容 |
| --- | --- |
| [设计总纲 v1.0](./ARCHITECTURE_V1.md) | 七项设计理念 |
| [构建系统 v1.0 修订 1](./BUILD_SYSTEM_V1.md) | 命令、预设、包与目标、依赖、产物、运行和调试 |
| [项目组织 v1.0](./PROJECT_ORGANIZATION_V1.md) | 官方单仓库、工程聚合、依赖方向、测试与验证目录 |
| [开发风格 v1.0](./DEVELOPMENT_STYLE_V1.md) | Rust、C++、Go、文档语言和提交风格 |
| [Rust Verified Core v1.0 修订 7（ABI 1）](./RUST_VERIFIED_CORE_V1.md) | 原生入口、133 个方法、Endpoint.Call、受信能力引用与交付、SMP 验收 |
| [Glenda IDL v1.0 修订 4](./IDL_V1.md) | 库、值编码、能力与借用、长期授权交接、三语言绑定 |
| [C++ 驱动框架 v1.0](./CPP_DRIVER_FRAMEWORK_V1.md) | Unicorn、提供者关系、设备授权、I/O、停止与解绑 |
| [内核态 Go 运行时 v1.0 修订 3](./KERNEL_GO_RUNTIME_V1.md) | Rust 运行时、Go 编译契约、并发、GC、暂停进展与卸载 |
| [单机系统服务 v1.0 修订 3](./SYSTEM_SERVICES_V1.md) | 八个执行体包、五个 Unix 包、提供者、启动次序与透明 Loan |
| [Persona 插件与 Linux v1.0 修订 3](./PERSONA_LINUX_V1.md) | 统一插件框架、唯一 Linux 实现、ELF、线程、信号和返回 |
| [原生 Unix 服务协议 v1.0 修订 3](./UNIX_PROTOCOL_V1.md) | 七个 Unix 协议共 175 个方法，另列 20 个 Linux 扩展入口 |
| [Linux 调用逐号矩阵 v1.0](./LINUX_SYSCALL_MATRIX_V1.md) | 385 个名称，712 个 Sentry 架构条目，Linux 版本与额外 ISA 对照 |
| [Alpine 验收 v1.0](./ALPINE_ACCEPTANCE_V1.md) | 从 virtio-blk 上的 ext4 到 OpenRC、联网、签名安装与重启 |

**当前范围。** 只冻结官方单仓库中的单机内核，预设指定一个 ISA。系统服务只用 Go，C++ 只负责驱动，Rust 负责机制和语言运行时。其他服务语言、跨机功能和第三方 SDK 不属于本轮。冻结文档规定设计，未声明已有可运行内核。

**阅读顺序。** 总纲只述理念，各领域按对应分文档实施。核心功能、方法和记录以修订 7 为准。受信窗口仍须核实特性位 7。IDL 协议名及权限以 IDL 修订 4 和构建修订 1 为准。当前只实现 Linux Persona。原生 libc、其他 Persona、容器阶段及模块装载二进制 ABI 另行处理。未决提案保留在[设计讨论稿](../../DESIGN.md)，不得作为已经具备的接口。

**嵌套 Direct Call。** [核心 §20.3](./RUST_VERIFIED_CORE_V1.md#L1157)规定逐跳验权、整链计费和后进先出恢复。[运行时 §4.3](./KERNEL_GO_RUNTIME_V1.md#L91)按栈余量、帧容量和运行约束逐跳准入，不设固定 ABI 深度。[IDL §5.1](./IDL_V1.md#L116)规定内层失配如何返回。[系统服务 §5.1](./SYSTEM_SERVICES_V1.md#L150)给出混合调用的预算示例。Direct Dispatch 保留同核交接，原生 [Endpoint.Call](./RUST_VERIFIED_CORE_V1.md#L1097)、ABI 1 和线路编码不变。

## 文件校验

按原始字节计算，索引自身不参与校验。

| 文件 | SHA-256 |
| --- | --- |
| `ARCHITECTURE_V1.md` | `3732de6a0d708bd8eac28c820b5b6985e3bf39cf8a1b2dd06bc1a1f21b4a376e` |
| `BUILD_SYSTEM_V1.md` | `0f72dd734657e889aee54b0a9cd4560f00da87c4b1a1de2e70018e88f34cb8ac` |
| `PROJECT_ORGANIZATION_V1.md` | `941646d5029e8ef1d7d227f2f128339afb1fe994cda02abfaefdb03c9a85b484` |
| `DEVELOPMENT_STYLE_V1.md` | `c16c544cfa9e5981fbb9d9d04500e44679d2e4459e8414487b57db63c51657a9` |
| `RUST_VERIFIED_CORE_V1.md` | `3fcb9f3f0932a54405e400034598b74151c30c34556f963968e5f813475afe8d` |
| `IDL_V1.md` | `37fe3bb04040f6ebcef1eb5fb712e377c0b5209ef67ba6fc1a81c4c55054a14d` |
| `CPP_DRIVER_FRAMEWORK_V1.md` | `6b9d5cabb0d14f25548b30f5bdaee460389736936ec8ff2c7f85bde2673fe8b9` |
| `KERNEL_GO_RUNTIME_V1.md` | `ef08fbd0be0dc1e034c6839c63a553ab78253ae0e5b65f67e3a144160b245fb2` |
| `SYSTEM_SERVICES_V1.md` | `5e6232873d090c9b4c4f2a9d91fd01e9c6db1cf6390b511ae60c2018c60e9162` |
| `PERSONA_LINUX_V1.md` | `8f27d144eec3f7e82d054378d2f0409d247cc947efd8e42e7b48ccc6e7adfa3d` |
| `UNIX_PROTOCOL_V1.md` | `889162e3953f5d0a048f4e445973fcab06cfb43a0e343f2e7ab92482bb89f297` |
| `LINUX_SYSCALL_MATRIX_V1.md` | `fc58862b17929eacc40f1942999a8ce3595b7f0dfed34b5993ef79fd7777da64` |
| `ALPINE_ACCEPTANCE_V1.md` | `d081a5d51938c3d0891c4ecb2abc9e8a3c01c0a1f6131e15b83cbda0e510f627` |
