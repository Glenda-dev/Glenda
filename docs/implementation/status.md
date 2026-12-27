# Glenda 实施与验证范围

[内核成熟度审计](kernel-maturity.md)以 `a923ea4` 为基线，逐项对照冻结稿、Linux v6.18 和 seL4 13.0.0，列出可运行路径、受限条件与验证顺序。

## 当前系统

[原生 Go 多线程与计时](go-smp.md)记录同一张四架构盘上的工作线程执行区间、GC、栈复用、退出和应用吞吐。[SMP 设计选择](smp-decisions.md)汇总测量口径、备选方案和已知限制。

[设备分层与换槽验证](device-stack.md)说明 DTB、ACPI、总线发现、驱动目录、授权与中断交付。[多核实测](../../tests/smp/README.md)列出同一地址空间内并行用户线程、定时抢占、回收、重映射与当前调度限制。

[Linux 启动和根卷](linux-boot.md)使用 `riscv64-linux`、`aarch64-linux`、`x86_64-linux`、`loongarch64-linux`。四种原生 UEFI 装载器从同一张 GPT 盘选择一个内核和 24 个模块的 FatELF 切片。RV64 和 ARM64 使用 virt 与现代 virtio-mmio，AMD64 使用 Q35 与现代 virtio-pci，LoongArch64 使用 virt 与现代 virtio-pci。每台机器按 `--disk` 挂接独立的 ext4 写层。仓库中的实测使用 QEMU TCG。AMD64 的 KVM 入口需要可访问的 `/dev/kvm`。

四个 Linux 预设默认启动 4 个 vCPU。`run` 和 `debug` 支持 `--cpus 1|2|4|8`。自举后各在线核进入同一调度循环。参见[对称调度和亲和性](../../tests/smp/symmetric.md)、[原生线程](../../tests/native/smp.md)和[每核决定与迁移](../../tests/context/scheduling/README.md)。共享的受信服务页一次只能由一个调用者使用。测试覆盖 QEMU TCG，物理机周期数、NUMA 和中断时延待测。

[多核应用验收](alpine-smp.md)记录 Alpine OpenRC、SSH 和 Debian glibc、binutils、TCP、SQLite 的启动与实测结果。下表单独标明各组验证覆盖的架构。早期基线保留当时的介质、构建参数和报告。

| 检查项 | 证据与边界 |
| --- | --- |
| [修订 2 的四片装配](../../README.md) | 提交 `711336b6b708` 的同一张 GPT 盘完成 [84 次 Alpine 主验收](acceptance/711336b6b708/main-public.json)、[40 次补测](acceptance/711336b6b708/supplement-public.json)和 [264 项 Debian 检查](acceptance/711336b6b708/debian.json)。三个报告的镜像 SHA-256 均为 `884e455fe440174bbb161bb813e3faaeaa6451c27b4c27e63fe47671020fe072`。 |
| [Native](native-nginx.md) | 四架构共用 FatELF 根卷，[Buildroot 外部树](../../tools/buildroot/README.md)产出原生程序、动态装载器与库。另验静态和动态 musl、pthread、Nginx，详见[重建记录](native-rootfs-rebuilt.json)和[单机测量](native-nginx-bench.md)。 |
| [VM1](vm1.md) | 隔离的 QEMU AArch64 EL2/VHE 和 GICv3，加载未改动的 Linux 6.18，核对复位、双核、I/O 和中断。物理设备隔离、实时时延和真机迁移仍待验。 |
| [KHI 与 XNU](../../runtime/xnu/README.md) | 已验证[冻结版 xnu-12377.1.9](../../tests/virtualization/khi/xnu19-four.json)及[原默认版 xnu-12377.121.6](../../tests/virtualization/khi/xnu1216-four.json)。裁减后的 Mach 内核入口和两个内部任务分别走 VHE 与托管路径。见[同一 KHB1](../../tests/virtualization/khi/common.md)、[拒绝条件](../../tests/virtualization/khi/preflight.md)、[向量现场](../../tests/virtualization/khi/simd.md)及[任务活动 ID](../../tests/virtualization/khi/activity.md)。未运行完整 BSD 和 Darwin 用户空间。 |
| [三机演练](cluster.md) | 分别验证双向 TLS 和隔离 Soft-RoCE。包含原生线程、内存、等待、控制、卷和外部 HTTP 连接。各项实测范围单列。[Linux Persona](linux-persona.md)另验。 |
| [四架构共盘](four-isa.md) | 同一 UEFI 镜像通过 84 次 Alpine 主验收和 40 次补测。另有 1,040 个应用计时样本、原生 IPC 四轮测量和 LoongArch64 空闲占用对照。 |
| [Debian glibc](../../tests/debian/README.md) | [四架构 264 项](debian-four.json)，覆盖 SysV init、PAM、服务、进程、网络、APT 本地安装与同盘重启。另见 [GNU binutils](../../tests/debian/binutils.md)。 |
| [Linux 常用接口](linux-compatibility.md) | 文件锁、内存锁、挂载身份、inotify、终端、会话和浮点向量寄存器的实测范围。 |
| [Linux 路由](rtnetlink.md) | 四架构在 BusyBox、iproute2 和 musl 中交叉核对地址、路由与邻居。 |
| [io_uring](../../tests/uring/README.md) | 四架构验证共享队列、常规文件读写、线程和信号、就绪通知及真实 liburing。 |
| [三架构 Alpine](three-isa.md) | 每个版本分别复核 63 次主验收、30 次补充引导。每种架构均有独立的联网安装与同盘重启记录。 |
| [固件和多核](alpine-smp.md) | 次核参与启动握手、即时与延迟回复，再退出任务分派。常驻服务和用户进程仍在首核执行。 |
| [原生 IPC](call.md) | 两个非特权程序验证 Short、Call、异步领取、超时与取消。GDB 从实际寄存器读回冻结 ABI。 |
| [文件服务性能](persona-performance.md) | 三架构分别比较 stat 结构编码和 getdents64 批量返回。保留 72 次交替引导的计时与校验结果。 |
| [Go 运行时](go-runtime.md) | 单独的签名模块诊断使用真实 LLGo 入口和独立线程，覆盖早到、晚到、接纳后未领取时取消与接收端竞争。常驻服务仍在受信域中。 |
| [SSH](../../tests/ssh/README.md) 与 [应用](../../tests/apps/README.md) | 支持临时交互式终端和非交互命令。[PostgreSQL](../../tests/apps/postgres.md) 经 apk 安装，验证两种认证方式、多进程锁竞争、回滚及持久化。Node.js 采用 `--jitless`，保留 W^X。 |
| [自托管](../../tools/selfhost/README.md) | 独立核对 GitHub 提交、签名的构建工具、停止后的工作盘、导出物和重新引导记录。[来宾产物验收](../../tests/alpine/sealed.md)复用已有磁盘，避免宿主重建覆盖待测物。 |

## 双架构历史基线

下文数据对应 2026-12-25 的已验证快照，源文件摘要为 `b26b2172f8ed463929f0849dea11d07353c7e15982c536cf3b1a930b22b5b3ac`。为自托管增加的后续改动需单独验证。

该基线使用 `riscv64-alpine` 和 `aarch64-alpine`。一张 GPT 盘同时提供两个原生 UEFI 入口、一个内核 FatELF 和 24 个模块 FatELF。每次启动按架构挂接独立的 256 MiB ext4 数据盘。两个预设均使用 QEMU TCG virt、单 vCPU、2 GiB RAM、现代 VirtIO MMIO 块设备和网卡。启动后由 Glenda 管理地址空间、任务、设备和系统调用，运行 Alpine 3.25.1 的动态用户程序。

构建、交互终端和完整回归命令见[仓库入口](../../README.md)。输入版本、验收记录及拒绝条件见[双架构验收](alpine.md)。[冻结规范](../design/README.md)保留原文，其中的“未测”是冻结时的记录。下表说明本次能由代码与测试证明的范围。

### 基线验收依据

2026-12-25 UTC，[主矩阵](alpine-results.json)在 RV64 与 ARM64 各完成 21 次启动。A1–A3、B1–B2、N1–N2 全部通过，另测了断电恢复、缺盘和失败安装。两边都用原厂 apk 从 Alpine 官方 HTTPS 仓库安装 openssl 3.5.10-r0，并在同卷重启后再次执行。40 次进入用户态的开机共记录 [540,698 条系统调用返回](alpine-syscalls.md)，未观察到 ENOSYS。另两次故意拔掉根盘，均在进入用户态前停止。

| 本次输入 | 标识 |
| --- | --- |
| 共同的 GPT 启动盘 | `baec4ef62d3bb157209a59d1c4d3ad5f81f192aceed9afe04a6000bc77d159b3` |
| ARM64 初始根卷 | `7a844349576bf3b0453769f85694f2a0d9eabfd8d48d96ebc4d58eafe9681ddf` |
| RV64 初始根卷 | `cc86e8d35ac9c9038809809166472844eda6c185c79997fd8a6b2a26e4642c17` |
| 工作树 | `b26b2172f8ed463929f0849dea11d07353c7e15982c536cf3b1a930b22b5b3ac` |

工作树基于 Git 提交 `9f4057b3090693f2a33ede1f1df71ffcccff852a`，当时实现尚未提交。[摘要生成逻辑](../../tests/alpine/accept.py)包括未跟踪的源文件，按路径、内容、可执行位和链接目标核对 413 项。根目录 README、实施报告与被忽略的构建输出不参与摘要，13 份冻结设计文档保持原样。

[同批补充验收](alpine-supplement.json)另有 20 次启动。两种架构各完成浮点和信号现场、地址转换、向量 I/O 三项探针，按预期拒绝三种启动内容篡改和两种根卷故障，并在同步成功后用两次启动检查断电与重启。全部原始记录重新审核后，两个公开摘要均与首次输出逐字节相同。重建 GPT 启动盘的结果也与本轮对照二进制相同。

除此之外，两个单架构的 `cargo xtask … run --disk target/alpine` 入口和本地试用包 `glenda-alpine-3.25.1-baec4ef62d3b` 分别从实际串口核对了架构、PID 1、Alpine 版本和环境退出。试用包复用了同一张已经审核的 GPT 盘。ARM64 的常规验收使用 Cortex-A72。额外换成 QEMU `max` CPU 运行浮点、地址转换和向量 I/O 三个探针，也均通过。这三次只覆盖探针工作负载。

另有 74 项 Rust 工作区测试、四个包的 47 项 AddressSanitizer 测试、72 次 Go 竞态检测下的测试、7 项有限状态对照及 6 项 Z3 反例查询。开启额外检查后复跑的用例可能与常规用例相同。六项查询均为 unsat，[验证边界](../../verify/kernel/core/README.md)只覆盖相应模型和引理。

### 基线实施里程碑

| 阶段 | 已实现及实测路径 | 边界 |
| --- | --- | --- |
| M0 工程 | Cargo 工作区、Go 模块、CMake、Ninja，预设解析、显式包、契约校验、双架构构建、打包与调试。13 份规范逐字节核验 | 面向树内产品，未开放通用第三方 SDK |
| M1 固件 | [EFI 装载与 GBI1](../../boot/README.md)，核对交接记录和容器，以高地址入口接管。内核按开发密钥复核模块与服务绑定，拒绝签名、权限和映像篡改 | 固件、内核与签名主机构成信任基。未启用 Secure Boot 或防回滚 |
| M2 架构 | RV64 Sv39、ARM64 EL1、定时器、RTC、用户态陷入与返回、浮点和信号上下文。[页表切换与权限](translation.md)覆盖 COW、撤权、重映射和代码发布 | Alpine 在单核运行。多核诊断检查次核上线，未验证跨核调度和迁移 |
| M3 能力和内存 | [核心](../../kernel/core/src)提供有界 CSpace、派生、撤销、票据与 Untyped 状态机。常驻系统使用授权页帧租约，创建独立进程根，退出时核账 | 实际服务使用专用启动授权和预留内存，通用对象创建、跨空间交付、多核失效回执仍未全接通 |
| M4 IPC 和硬件 | 双用户主体测试真实提交、领取、回复、取消、通知与确认。生产预设通过已签名的方法掩码同步调用常驻服务，驱动协商、操作队列并复位 | 公共 133 项方法号有契约检查。通用 Endpoint.Call、异步 Loan、IRQ、DMA 隔离和 VCPU 尚未完整覆盖 |
| M5 接口与装载 | 7 个 IDL 库、33 个协议、428 个方法的声明与三语言值编码。树内 [resident 绑定](../../interfaces/resident/gate.idl)含 20 个协议、212 个方法，27 条有向连接。[内部装载规范](boot-modules.md)涵盖两种产品 | 诊断产品可以装卸两个静态 PIE 模块。Alpine 产品的常驻映像保留到关机，未实现在线升级 |
| M6 Go 运行时 | LLGo NewGen 编译 Go 入口，Rust 提供叶函数运行支持，执行目标机器码。精确根、标记清扫、帧和载体有单独的模型与回归 | 叶函数使用预留缓冲和同步调用。完整并发 Go 运行时、实际 GC 接线与 G1–G13 验收仍待完成 |
| M7 执行体与驱动 | [启动管理](management.md)创建分区、额度、域及设备授权，检查服务关系。C++20 实现 virtio-blk 与 virtio-net。拒绝缺盘、容量或校验错误时检查设备停止和授权回收 | 22 个 Go 服务入口和两个 C++ 驱动在受信内核域。设备只覆盖当前直连一致内存配置，没有独立 IOMMU 域 |
| M8 文件和网络 | 全卷预读、可写 ext4、[全数据日志与回放](journal-performance.md)、VFS、[环境视图](views.md)、串口终端。网络服务接入 Rust smoltcp，使用真实网卡和 QEMU 出站 | 受限 ext4 特性与容量、单根挂载和固定 IPv4 配置。[失败卷发布](volume-publication.md)依赖宿主选择器 |
| M9 Unix 和 Linux | 进程、文件、终端、等待、套接字、动态 ELF、musl、信号、进程组、[阻塞与定时器](wait.md)运行在 Glenda 上。向量 I/O 及平台调用另测 | 协议声明、路由表和调用语义分别验证。尚未取得全部 Sentry 条目、所有 Linux 扩展或任意发行版兼容结论 |
| M10 Alpine | [主矩阵](../../tests/alpine/accept.py)按每架构 A1–A3、B1–B2、N1–N2 独立判定，还包括断电、缺盘、安装中断及两种空间不足 | 结果只针对上述两种 QEMU 产品。真机与同 ISA Linux 对照均未测 |
| M11 验证 | [独立审核](../../tests/alpine/audit.py)、[有限状态对照及 Z3 引理](../../verify/kernel/core/README.md)、篡改拒绝、错误注入、GDB 高地址断点、来宾和宿主基准 | 未证明并发精化、硬件内存序、设备失效或整个系统的进展性质 |

### 基线启动路径和诊断范围

1. 固件从 ESP 选取 `BOOTRISCV64.EFI` 或 `BOOTAA64.EFI`。装载器按机器号选取切片并退出固件。内核在 `0xffffffff80000000` 接管，替换页表，校验并启动所选产品。
2. Alpine 的 system 服务确认设备与分区身份。存储服务回放日志并检查根卷，通过授权后才进入 Linux Persona。安装根失败时不得改走内存根。正常退出依次停止定时器、执行最终检查点、复位设备、挂断终端、回收页帧及管理状态。
3. `*-uefi` 诊断预设另测首主体 Invoke、模块装卸、用户权限异常、两个独立地址空间的实际 IPC。`tests/boot/verify.sh` 复核 Debug 与 Release 公共盘、四核启动、一核和八核拓扑，以及 GDB 入口。次核经 SBI HSM 或 PSCI 上线后等待。
4. 开发中曾两次遇到 RV64 四核 EDK II 在进入加载器前停滞。后续 55 次独立复测及整套启动回归通过。仅 RV64 篡改拒绝诊断使用 `tcg,thread=single`，普通多核诊断保留多线程 TCG。这些复测不能排除固件偶发停滞。

### 如何阅读基线性能结果

使用同一架构的相同 PIE、干净写层和三对交替开机，对照早期 13 模块镜像与通过验收的 24 模块镜像。13 项操作的中位耗时均下降。下表给出同一组整机实验的结果。页内复制隔离实验使用另一套基线，两个实验的数字不可相乘。

| 整机项目 | ARM64 | RV64 |
| --- | ---: | ---: |
| 13 项延迟比值的几何平均 | 1.90× | 3.37× |
| 64 KiB 热读，MiB/s | 69.91 → 316.83 | 80.24 → 638.41 |
| 64 KiB 覆盖写，MiB/s | 32.50 → 231.55 | 41.10 → 392.72 |
| 4 KiB 写入并同步，ms/次 | 25.56 → 20.26 | 25.27 → 14.97 |
| 来宾睡眠时 QEMU 进程的单核占用 | 108.0% → 3.3% | 107.8% → 2.9% |

覆盖写复用已分配的区间，不包含持久化屏障。ARM64 同步耗时的开机间波动尤其大。计时结果受 TCG、宿主调度与存储影响。另在宿主对 25 项 Go 服务基准各复测五次，125 个样本均报告 0 B/op 和 0 allocs/op，排除了预分配和初始化。

- [整机对照](guest-bench.md)在真实 Alpine 来宾中运行动态 musl 程序。测试覆盖元数据、管道、轮询、文件 I/O、内存、进程创建、环回传输、持久化和睡眠。
- [用户页内复制](usercopy-bench.md)隔离内核复制路径的改动，另测用户缓冲区模 8 的全部偏移。比较前逐字节核对 EFI 应用、全部 24 个模块和服务绑定。
- [宿主服务](host-bench.md)测 Go 代码、分配次数和 CPU 轮廓。[文件服务](service-bench.md)和[挂载同步](journal-performance.md)保留了独立优化的对照实验。
- [nightly Rust](core-bench.md)使用宿主 libtest 测核心算法，结果不能外推为目标平台的系统调用延迟。
