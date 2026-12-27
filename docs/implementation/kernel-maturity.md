# Glenda 内核工程成熟度独立审计

审计基线为 next 的 `a923ea4092e8d5a85cc56ac68b6bc23f6413b29d`。文内路径和行号均相对该提交，可用 `git show a923ea4:路径 | nl -ba` 核查。本次检查功能完整性、分层、可移植性和证据强度。工作区后续变更不计入结论。

**结论。** 已有可启动、会运行真实用户程序的四架构仿真产品，具备实质性的内核机制和设备 I/O。现有证据支持固定机器组合下的系统集成，尚不能支撑通用硬件内核、完整冻结 ABI、多核应用并行或有硬件隔离的生产部署。最应先改的是从平台事实到驱动绑定的整条链，以及与并行执行、设备回收相关的通用机制。换掉几处常量无法消除多层重复决策。

**分级。** P1 阻断相应对外能力或冻结合同，P2 限制扩展、运行效率或可重复验证。未发现可据本轮结果定为全产品无法启动的 P0。下文“实装”表示被实际路径使用，不保证生产就绪。“限定”指依赖特定产品、仿真或后端。“夹具”指自检或受控试验。“占位”仅用于有入口或方法声明却在所查路径没有实现。“未证实”表示证据不足。设计简称 Core、Driver 分别指 docs/design/RUST_VERIFIED_CORE_V1.md、CPP_DRIVER_FRAMEWORK_V1.md。

## 一、实际入口与发现

- **实装。** boot/loader/src/firmware.rs:103–159 读索引、校验产品、加载对应 ELF 和平台数据，uefi.rs:249 起执行退出引导服务流程。memory.rs:277–278,380 复制并保留只读区域，kernel/core/src/boot.rs:373–387,486 起核查描述所在范围，invoke.rs:218–226 生成 kind 8 授权。Core:166,178,256 允许 RSDP 或 DTB，RSDP 本身作为 GBI1 载荷合法。缺少后续表消费不能直接判为 GBI1 结构错误。
- **启动分流。** kernel/arch/src/platform.rs:250–291,314–428 执行首主体、授权、RAM、IPC、carrier、Go 自检，然后 leaf::run。leaf.rs:381–427 依批准记录、模块集合和产品类型进入虚拟化、恢复、Native 或常驻 Linux。启动自检通过仅覆盖该组转换。resident.rs:335–340 另起次核握手，不能把 platform.rs:427–428 的后续测试路径当成全部产品都经过。
- **P1，DTB 限定。** boot/loader/src/uefi.rs:221–243 取树，platform.rs:121 起和 185–220 处理 GICv3、启用 CPU、启动核和时基。Arm64 与 RV64 有真实解析。platform.rs:25–29,55–110 将 UART、根标识、VirtIO 基址和步长、槽身份、RTC 地址固化，遇整树任一 iommu-map 或 iommus 即放弃这一路发现。RTC 依赖网络和熵槽，Arm 特判 disabled 的 PL031。memory.rs:420–435 合成相邻 MMIO 页，kernel/arch/src/resident.rs:357–390 再算相同物理位置。应按受支持总线的地址单元、ranges、状态、完整 reg、IRQ 父和一致性逐实例解析，无法解释的转换明确拒绝。设备身份从获准的受限探测取得，独立处理可选 RTC、熵源和未接设备的 transport。共享同页时保留 Provider 代理。
- **P1，ACPI 限定。** boot/loader/src/uefi.rs:298–319、amd64.rs:20–33 查 ACPI 2.0 GUID、核对 RSDP 和两次校验。arch/x86_64.rs:82–97 基于 EFI MP Services 和本地 APIC，arch/loongarch64.rs:135–151 只填启动核。未见从 RSDP 继续构造经清单约束的 XSDT、MADT、MCFG 等资源图。先实现所选表的受界读取、长度、校验、地址归属和重叠核对，保留来源和冲突策略。仅按表获取 CPU、IRQ 和 PCI 窗口不能宣称支持完整 AML、设备命名空间或电源管理。使用 EFI PCI I/O 独立枚举也不等于 ACPI 解析。
- **P1，PCI 限定。** uefi.rs:323–398 确实枚举协议句柄，却只接受段/总线/功能为零及设备号 4、5、龙芯另加 6，由槽推现代 VirtIO ID，按固定索引存储并写 command 开启主控、屏蔽 INTx。amd64.rs:35–86 校验 ID、BAR4、cap 及指定布局，libs/virtio/pci.hpp:43–85 再按偏移模拟传输。uefi/fabric.rs:10–53 另有外部窗口专用清单。普通设备改用实际 BDF、ID、cap、BAR 长度和通知乘数，保留多候选并用显式批准选择，不靠发现顺序。为退出 UEFI 后的配置访问预先建立受控路径，主控启用延迟到隔离、队列、完成路径均获批。

## 二、驱动与回收

| 范围 | 基线证据与判定 | 验收要求 |
|---|---|---|
| P1 绑定 | Driver:9–10,24,70,80–84 要求 Provider 报候选、Unicorn 排序、独立实例与绑定代次。services/management/device/guest/entry.go:7–12,22–69 有 epoch、重复检查和清空，但以 VA、两个角色位和架构配对。kernel/arch/src/resident.rs:507–522 MMIO 实读，PCI 将存在标志转换成固定 magic/version/ID。leaf.rs:322–326 另有按名探测。 | 单一事实表贯穿 loader、Provider、目录和驱动。固定宿主 VA 可作映射约定，不能充当实例身份。换槽、换设备顺序、同型冲突、缺网卡、同址再插均验证选择和代次。 |
| P1 驱动接入 | drivers/net/virtio-net/net.cpp:19–31 和 drivers/storage/virtio-blk/block.cpp:9–12 编译期选择窗口，两个 Glenda.toml 只列 kernel、声明 irq min=1。kernel/arch/src/user/application/resident/node.rs:24–53 按 ISA 选择窗口并借专用 DMA 区。resident.rs:1029–1049 用角色号传私有布局。 | 让驱动消费获批区间、传输、队列和 DMA 地址。按 Driver:91–105 核对 040B/0304 窗口和整页隔离。若只支持内核宿主和轮询，应准确声明能力，并拒绝要求未实现宿主或 IRQ 的组合。 |
| P1 IRQ、IOMMU、DMA | Core §11 和 Driver:105–120 要求绑定、启用、停机与排空。interfaces/core/methods.tsv:74–76 有 0430–0432，普通 dispatch 未见执行或平台 IOMMU 映射、失效确认。PCI 轮询和专用 RAM 可以跑 I/O，专用页本身不能约束外设。 | 在无隔离时拒绝要求隔离的直接 DMA 和直通。分别跟踪设备停止、IRQ 屏蔽及在途退出、缓存所有权、IOVA 撤销和失效完成，全部确认后方可重用。将仿真特许与通用部署显式区分。 |
| 已有回收基础 | block.cpp:75–83,140–187 有队列检查、超时和复位。resident.rs:450,568–598 独立尝试停机，失败保留授权与计费。设备管理 op 3 依赖宿主已复位。 | 保留失败隔离行为，增加部分初始化失败、复位超时、迟到完成、仍有引用、重复解绑、旧代次重启测试，核对整个生命周期的页和路由占用。 |

## 三、核心与产品执行边界

- **P1 方法可达性。** Core §§3、6–11、18。kernel/arch/src/platform.rs:432–476 分派专用和普通入口。kernel/core/src/invoke.rs:137–145,371–429,442–547 存在方法识别、权利检查与具体实现三层。查询、派生、关闭、撤销、BootGet、时间和部分特征查询有实装，普通网关对未接入方法返回 UNSUPPORTED。interfaces/core/methods.tsv:21,54,59 的 0304、040B、0412 不能由表中出现认定已实现。invoke.rs:557 起单测核对方法号。carrier.rs、IPC、VM 有独立分派，不能把普通入口的默认返回外推到所有后端。应建立按主体、产品、特征位、方法的矩阵，逐一从实际 trap 发起，检查成功后的对象变化和失败后的状态不变。
- **实装与未证实，CSpace 和 IPC。** kernel/core/src/cspace.rs:171–213,292–342 解析来源、派生、在途接纳和完成，cspace/give/import.rs:148,213 有导入与授予。ipc.rs:161–224 实现通知，ipc/native.rs:129–189 和 ipc/native/calls.rs:124–231 有提交、确认、取消、收发与直接调用。kernel/arch/src/user/application.rs:140–169 从真实用户寄存器进入线程 Pair。Core §§8、15–16、19 仍需跨空间、跨核并发撤销、超时与取消竞争、执行者退出及快速/慢速路径结果对比。已有顺序测试不足以验证锁、硬件内存序和进展。
- **P1 内存。** kernel/arch/src/vm.rs:334–468 有页表安装、别名权限、分配释放和映射检查，resident.rs:842–865 真正捕获写故障、CoW 后重试，1086–1089 提供专用映射入口。不能据此推导通用 Frame/AddressSpace ABI 或并行失效已完成。Core:486 要求根的活跃 CPU 与版本、CPU/二阶段/IOMMU 分别确认。验收须在两核同时使用同一地址空间时执行降权、解除、重用和执行权限发布，阻止过早回收。
- **P1 调度与 SMP。** kernel/arch/src/smp.rs:105–145,149–165 等待 ONLINE，完成远端 Call，普通 AP 发布 QUIESCENT 后 park。AArch64 smp/hosted.rs:35–81 有专用执行者例外。resident.rs:785–798,834–844 由 BSP 控制定时器和用户执行。user/application/threads.rs:448–498 按全局当前线程循环选择，无候选时 spin_loop，多线程约 100 Hz 定时。非通用每核运行队列。Core:635,641–645 需要许可、执行代次、预算和迁移交接。验收须同时观测两核不同普通线程持续前进、远端唤醒、同一线程唯一执行、预算结算、停核排空和无任务低占用。LoongArch 单核单列。
- **时钟和中断。** kernel/arch/src/preempt.rs:29–78,130,191 起有真实时钟、抢占和中断路径。x86_64/sources.rs:19–45 采 CMOS，sources.rs:14–21,158–291 在其他配置内含固定窗口和 RNG 队列。局部定时器可用不证明通用外设 IRQ 路由。分开测试单调时间、实时钟来源、缺失熵源、频率换算、重装、空闲唤醒与设备中断撤销。
- **P2 分层。** Native 经 startup.rs:161–202、user/application.rs:89–121 选择 root 和运行时，再到线程与 Pair。Linux 经 resident.rs:721–898、985 起调常驻服务和用户任务。startup.rs:138–153 的已批准模块在专用栈同步调用，tasks.rs:116 起负责用户执行。两者与单独用户地址空间的服务有不同边界。受信宿主是 Core §§18、20 允许的配置，问题在于 Rust 还直接解释产品角色、路径、部署和资源策略。按 ARCHITECTURE_V1、NATIVE_ABI_V1、PERSONA_LINUX_V1 分开受信机制与产品选择，保持 Native、Linux 的真实 trap、进程、文件和网络回归。
- **限定的 VM1、KHI。** boot/loader/src/firmware.rs:126–132 选择保留 EL2，kernel/arch/src/startup/virtual_machine.rs:154–174,597,710 分流 VM1、KHI、托管与 KHB 检查。aarch64/hypervisor/hardware.rs:189,204–227,349 起有真实探测、失效和执行；external.rs 的 exercise 位于 startup/virtual_machine/ 下，属于受控验收。docs/implementation/vm1.md:1–7 的环境是 AArch64 virt、VHE、GICv3、TCG。CHIMERA_V1:156 的 xnu-12377.1.9 和 tests/virtualization/khi/common.md:3 的 xnu-12377.121.6 不同，须保留版本偏差。按 HYPERVISOR_V1 与 KHI_V1:144–146 分验 VM 与 hosted，核对退出、复位、旧映射撤回、IRQ 重投和拒绝无隔离直通。内部 Mach 任务不证明完整 Darwin。
- **限定的跨机路径。** startup/fabric.rs:109–166,195–242,480 对窗口、授权、RNIC 头和共享来源做检查，明确拒绝 QEMU 硬件一致性声明。resident/remote.rs:82–139,212–261 处理报文和上下文。docs/implementation/cluster.md:5–9 的三节点为同 ISA，隔离 RXE 虚拟机模拟 RNIC。按 NATIVE_MIGRATION_V1 §12 和 CLUSTER_CONTROL_V1 §7 分验复制、共享窗口、陈旧确认、重启、断链和独占交接。不能外推物理 RDMA、异构现场迁移或硬件一致性。

## 四、成熟内核对照

Linux 采用 [v6.18 源码](https://github.com/torvalds/linux/blob/v6.18/Makefile#L2-L5)，对照使用上游固定标签。微内核采用 [seL4 13.0.0 发布版](https://docs.sel4.systems/releases/sel4/13.0.0.html)，部分功能取决于平台、SMP 或 MCS 配置。对照可观察行为和职责划分，未对这些内核做本地运行或性能排名。

| 维度 | Linux v6.18 | seL4 13.0.0 | Glenda 应达到的可验证效果 |
|---|---|---|---|
| 启动、发现与可移植性 | [OF 平台枚举](https://github.com/torvalds/linux/blob/v6.18/drivers/of/platform.c#L398-L440) 与 [ACPI 总线扫描](https://github.com/torvalds/linux/blob/v6.18/drivers/acpi/scan.c#L2429-L2460) 提供两条设备发现路径。 | [Arm 引导](https://github.com/seL4/seL4/blob/13.0.0/src/arch/arm/kernel/boot.c#L305-L379) 接受设备树物理地址、大小并处理启动资源。内核可以只承担受控交接，完整设备目录交由上层。 | 允许特定板级配置，须明确支持表、拒绝条件、来源和上层可消费性。每种 ISA 至少验两种有效布局。 |
| 总线与驱动 | [PCI 扫描](https://github.com/torvalds/linux/blob/v6.18/drivers/pci/probe.c#L2865-L2910) 与 [VirtIO 现代传输探测](https://github.com/torvalds/linux/blob/v6.18/drivers/virtio/virtio_pci_modern_dev.c#L211-L304) 分工。 | [Frame 映射](https://github.com/seL4/seL4/blob/13.0.0/src/arch/arm/64/kernel/vspace.c#L1382-L1450) 和 [IRQ 能力](https://github.com/seL4/seL4/blob/13.0.0/src/object/interrupt.c#L86-L153) 为上层管理设备提供机制，不要求微内核内置整套 PCI 栈。 | 保留 C++ Provider、Go 管理和 Rust 执行权限的设计，禁止消费者重复解释槽位。 |
| CPU 调度、SMP | [唤醒和目标队列](https://github.com/torvalds/linux/blob/v6.18/kernel/sched/core.c#L4260-L4296) 选核、迁移并入队。 | [调度和选择线程](https://github.com/seL4/seL4/blob/13.0.0/src/kernel/thread.c#L351-L440)、[跨核 IPI](https://github.com/seL4/seL4/blob/13.0.0/src/smp/ipi.c#L90-L128) 区分远程调用与重新调度。 | 必须验证长期可运行的次核和执行权交接，握手、专用执行者、客体双 vCPU 分开记。 |
| 内存与 IPC | [缺页处理](https://github.com/torvalds/linux/blob/v6.18/mm/memory.c#L6067-L6115) 与 [SysV 消息发送](https://github.com/torvalds/linux/blob/v6.18/ipc/msg.c#L801-L885) 各有真实调用、等待与失败路径。SysV 语义只作为生命周期示例。 | [端点收发](https://github.com/seL4/seL4/blob/13.0.0/src/object/endpoint.c#L20-L176) 与 [能力撤销](https://github.com/seL4/seL4/blob/13.0.0/src/object/cnode.c#L528-L554) 可沿对象操作追踪。 | 除顺序模型外，需实际 trap 到对象变化、撤销与等待竞态、硬件映射生效和失效证据。 |
| DMA 与 IRQ 回收 | [DMA API 规范](https://docs.kernel.org/6.18/core-api/dma-api-howto.html)、[IOMMU 解除映射](https://github.com/torvalds/linux/blob/v6.18/drivers/iommu/dma-iommu.c#L761-L795) 和 [通用 IRQ 接口](https://docs.kernel.org/6.18/core-api/genericirq.html) 分别处理地址、同步和中断生命周期。具体设备仍需正确停机。 | [IRQ 删除、屏蔽、通知](https://github.com/seL4/seL4/blob/13.0.0/src/object/interrupt.c#L175-L224) 有独立转换。IRQ 能力失效不能证明 DMA 停止。 | 同时具备设备、CPU、IRQ、翻译域完成证据，再归还内存。 |
| 成熟度证据 | 按配置检查上述通用路径，再用设备和工作负载验证目标平台。源码中存在实现不保证所有机器可用。 | [官方验证假设](https://sel4.systems/Verification/assumptions.html) 限定证明适用范围。该网页是项目说明，不能据此声称 13.0.0 全配置、驱动或 SMP 都已证明。 | 列明构建身份、平台、配置、样本、失败与未运行项。区分有界搜索、局部证明、仿真回归、物理设备实测。 |

## 五、本轮复跑和历史证据

用 `git archive` 从指定提交独立提取所需源文件。宿主 x86_64-unknown-linux-gnu，rustc 1.103.0-nightly (9431e4e32 2026-12-23)，LLVM 23.1.8。仅宿主测试，未启动额外大规模仿真、真机、Z3 或跨机任务。可在仓库根目录按下列命令重跑。

```sh
set -eu
work=$(mktemp -d)
git archive a923ea4 | tar -xf - -C "$work"
cd "$work"
export TMPDIR="$PWD"
sh tests/verification/run.sh
rustc --edition 2024 --test -C codegen-units=1 kernel/core/src/lib.rs -o coretest
./coretest --test-threads=1
{ grep '^pub type Result' boot/loader/src/lib.rs
  echo '#[path="boot/loader/src/amd64.rs"] pub mod amd64;'
} >loader_test.rs
rustc --edition 2024 --test loader_test.rs -o loader_test
./loader_test
cmake -S . -B build
cmake --build build -j1
ctest --test-dir build
```

- 核心顺序有界对照 7/7。核心单测 117 通过、0 失败、1 默认忽略的宿主微基准 local_flight_cost。verify/kernel/core/README.md:9–19 说明模型约束和局部引理，不能据此声称内核整体已验证。
- 单独编译 loader 的 amd64.rs 原有测试，RSDP 校验和固定 VirtIO 布局两项通过。没有运行完整 UEFI loader。boot/loader/tests/loader.rs:228,295,380,458,474 另有交接、页属性和 APIC 相关用例。
- CTest 的 virtio-block、virtio-transport 两项通过。tests/virtio/transport.cpp:7 起为模拟寄存器。未覆盖真实中断、设备重新枚举、网卡与 DMA 域。
- 对照 docs/implementation/status.md:3–15 及 acceptance/711336b6b708/ 下 main-public.json、supplement-public.json、debian.json 的镜像字段，三者同为 `884e455fe440174bbb161bb813e3faaeaa6451c27b4c27e63fe47671020fe072`。主报告为 711336b6b708，84 次、physical 为 not-run，补测 40 次，Debian 报告有四架构结果。未重新计数 Debian 子项。docs/implementation/alpine-smp.md:3–7 如实限定 BSP。native-nginx.md:3 明示历史基线加工作区改动。上述证据不能自动升级为 a923ea4 或后续修复的通过记录。

## 六、建议验收顺序

1. **锁定基线。** 记录提交、工作树、工具链、镜像、固件和机器参数。保留现有固定四机启动与读写作为回归对照。
2. **先打通发现和绑定。** 用合成表验证 DTB 地址转换、禁用节点、RTC 独立性、ACPI 子表范围和校验、PCI 多功能和多候选。再在真实仿真入口换槽、换序和移除可选设备，逐层比对物理身份、授予区间、代次和真实磁盘与网络结果。禁止伪造存在或按角色合成身份。
3. **独立验证停止与回收。** 改声明与实际模式不符的 IRQ 要求，给出轮询及 IRQ 两类实测。未具备 IOMMU 后端时明确拒绝相应能力。插入重置失败、停机中完成和重绑，检查旧代次不可使用、隔离页不重用。
4. **补齐可达方法及多核闭环。** 先逐方法核验 ABI、CSpace、IPC、MM 的正反例，再做双核唤醒、预算、迁移、失效、停核和闲置。设备回收与多核映射两条工作可以并行，启用共享根并发前须共同通过。
5. **产品与硬件复核。** 用同一干净构建重跑 Native 与 Linux，另列 AArch64 VM1、KHI 两模式、三机复制与共享、实际物理板和隔离设备。每项给出测到的最强结论，未运行保留未证实。
