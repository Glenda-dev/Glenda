# 设备发现、匹配与运行时授权

本页记录[成熟度审计](kernel-maturity.md)之后的实现。规范边界见[驱动框架 §3、§7、§8](../design/CPP_DRIVER_FRAMEWORK_V1.md)和[核心 §11](../design/RUST_VERIFIED_CORE_V1.md)。以下是当前树内的受信常驻路径。GBI1、公开方法号和冻结产品契约均未改动。

## 从总线到驱动

分层参考 Apple 的 [I/O Registry](https://developer.apple.com/library/archive/documentation/DeviceDrivers/Conceptual/IOKitFundamentals/TheRegistry/TheRegistry.html)、[驱动匹配](https://developer.apple.com/library/archive/documentation/DeviceDrivers/Conceptual/IOKitFundamentals/Matching/Matching.html)与 [XNU IOService](https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.121.6/iokit/IOKit/IOService.h)。借用的是设备提供者、候选目录、探测、绑定和停止之间的责任划分。这里没有 IOKit 二进制兼容层。

| 层次 | 生产代码 | 归属与边界 |
| --- | --- | --- |
| 平台发现 | [DTB](../../boot/loader/src/platform/tree.rs) · [ACPI](../../boot/loader/src/acpi.rs) · [EFI PCI](../../boot/loader/src/uefi/pci.rs) | 先处理启用状态、地址空间与固件描述，再识别设备。MMIO 只读身份寄存器。PCI 核验现代设备 ID、能力链、BAR 的实际范围和启动介质身份。 |
| 资源交付 | [GHW1](../../boot/options/src/hardware.rs) · [映射](../../boot/loader/src/resources.rs) · [内核复核](../../kernel/arch/src/hardware.rs) | 先核对物理宽度、视图长度及重叠，再分配映射。内核独立核对启动代次、GBI1 的 MMIO 属性和物理偏移。 |
| 驱动目录 | [生成器](../../runtime/module/build.rs) · [产品过滤](../../runtime/module/src/resident.rs) | 从驱动包的 Glenda.toml 提取 ID 和支持的传输。实际候选还必须是产品批准并装载的角色。无包名顺序隐含的优先级。 |
| 匹配和生命周期 | [设备管理](../../services/management/device/guest/entry.go) · [系统管理](../../services/management/system/guest/entry.go) | 控制页的候选提案与已接受快照分离。按非零实例、现代传输版本和设备类型匹配。优先级相等且匹配不唯一时拒绝。实例和角色各只能有一个活跃绑定。 |
| 驱动执行 | [授权记录](../../libs/virtio/grant.hpp) · [磁盘](../../drivers/storage/virtio-blk/block.hpp) · [网卡](../../drivers/net/virtio-net/net.hpp) | C++ 驱动检查完整授权、队列与 DMA 范围。稳态 I/O 直接使用已绑定传输，无须每个包或块请求都经过设备管理。复位失败保留隔离状态，老代次不得重新启动。 |
| 平台控制 | [串口](../../drivers/serial/src/lib.rs) · [中断](../../drivers/interrupt/README.md) | 早期终端和启动阶段中断由特权代码持有。设备管理服务不接收这些寄存器的地址。 |

### 总线与资源规则

- 设备树路径处理多级 `ranges`、父总线禁用、`stdout-path` 别名与串口偏移。GICv3 和 PLIC 使用相同的父总线翻译。PLIC 的 supervisor 上下文由启动 hart 的 CPU 中断控制器和 `interrupts-extended` 次序确定。VirtIO 路由检查继承的 `interrupt-parent`、来源范围和独占性。未实现的 DMA 地址翻译或非一致缓存维护会阻止直接启用对应传输。
- ACPI 路径验证 RSDP、XSDT、表长、校验和及处理器拓扑。控制台从 SPCR、DBG2 或已识别的仿真主板配置选择。串口支持 NS16550A 的字节访问、32 位移位寄存器、AMD64 端口 I/O 和 PL011。轮询始终有上限，避免终端故障永久卡住日志路径。
- PCI 按固件枚举的身份和能力解析 common、notify、ISR、device 视图，验证偏移加长度和多队列通知地址。对照 [Linux v6.18 的现代 VirtIO PCI 能力处理](https://github.com/torvalds/linux/blob/v6.18/drivers/virtio/virtio_pci_modern_dev.c#L211-L304)。装载器以设备路径排除 ESP。启动卷与网卡均为当前产品的单实例角色，同类候选发生歧义时在驱动启动前拒绝，不猜测首个设备。
- GHW1 位于只读 BootData 的倒数第二页，命令行独占末页。GHW1 的 nonce 用于核对本次启动。不同字节视图可以位于相同的页上，交叠的字节视图和有冲突权限的页必须拒绝。共享页的细粒度边界由受信代码校验，硬件页表只能按页保护。
- GVD1 为 16 个 64 位字，依次是标识、代次、设备 ID、传输、IRQ、通知倍率、四组虚拟基址与字节数、BDF、实例号。块设备同步调用另附队列地址、控制页和方法实参。网卡使用其私有控制页的 64 至 79 号字。驱动复制授权记录，归还调用栈后不保留临时指针。
- 当前产品的管理角色、服务接口与单实例限制仍来自修订 7。产品没有显式优先级时全部同级。新增同类型实现可以复用匹配和资源检查。新增设备类别仍须声明接口、支持的资源尺寸、产品角色和真实的设备协议。没有开放任意设备的用户态映射或 DMA。

## 可重复验证

宿主需要 Rust 工具链、Go、Clang、CMake、Ninja、dtc。在 Arch Linux 中由 dtc 包提供设备树编译器。运行仿真还需要四种 QEMU、对应 UEFI、debugfs、四个 Alpine 基础卷和离线 Dropbear 包。

```sh
cargo test --offline --locked -p glenda-loader -p glenda-boot-options -p glenda-module -p glenda-serial -p glenda-interrupt
go test -race ./services/management/{device,system}/guest
go test ./services/management/device/guest -bench=DiscoverBindRetire -benchmem -count=5
work=$(mktemp -d)
cmake -G Ninja -S . -B "$work/driver" -DCMAKE_CXX_COMPILER=clang++ \
  -DCMAKE_CXX_FLAGS="-O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer"
cmake --build "$work/driver"
ctest --test-dir "$work/driver" --output-on-failure
glenda --offline media x86_64-linux aarch64-linux riscv64-linux loongarch64-linux
image=target/image/glenda-alpine/release/universal/glenda.img
for isa in aarch64 riscv64 x86_64 loongarch64; do
  python3 -B tests/platform/relocate.py --arch "$isa" --image "$image" \
    --root "target/alpine/$isa/base.ext4" --ssh target/selfhost-apk --report "$work/$isa.json" || exit 1
done
python3 -B tests/platform/relocate.py --matrix "$work"/*.json
```

[换槽记录](../../tests/platform/relocation.json)包含同一张四片介质的 SHA-256 和实际启动事件。每轮由来宾 apk 离线验证并安装 Dropbear。SSH 写入一次性标记后执行 sync、退出、等待回收，最后用 debugfs 从那次运行的私有副本读回相同字节。另接入第二块候选盘，只有明确的多候选错误才算拒绝。汇总工具会检查各架构的设备身份、位置、视图、IRQ 和介质一致性。汇总只复核保留的字段，独立验证来宾行为需要重跑仿真。

## 常驻块设备完成中断

[统一回放](../../tests/platform/runtime-report.md)核对每个请求的票号、执行核、路由、完成状态以及回收。一次[四架构验证](smp-io.json)在同一份开启 PCI 授权的 FatELF 镜像上完成了 61 次运行。另有 14 次 PCI 授权和默认策略对照。主矩阵中的 1621 张设备票据均有对应中断，1057 次由借用工作的 CPU 完成。四架构依次验证了正常写入、依赖等待、取消、错误返回和撤销。删除或改写真实记录的 64 个反例均被拒绝。

ARM64 使用 GICv3，RV64 使用 PLIC，AMD64 和 [LoongArch64](../../tests/platform/extioi.md) 复用 PCI MSI-X 包装，控制器分别负责 APIC 和 EXTIOI 投递。PCI 表和 PBA 来自同一功能的固件资源。清退与配置按 32 位字读取 PBA，末字只检查有效位。LoongArch64 的当前四位目标字段限制可收中断的硬件编号。八核试验中，不可达的提交者可以把请求转发给四个可达 CPU。此限制不改变用户程序与调度策略的 CPU 准入。

## 尚有边界

默认块与网卡仍轮询。显式块 IRQ 模式支持本地处理、工作线程和异步刷新，只有一个有序设备队列、一个驱动栈，普通读写仍要等待设备。网卡未覆盖同等的中断模式。启动 RNG 的真实外部中断与用户态驱动的 IRQ 能力需要分别验收。默认 Q35 镜像使用 CPU 熵源，MSI-X 另由显式镜像验证。尚无生产 IOMMU 隔离、通用热插拔、无关设备的并行用户态驱动部署或真实主板性能证明。多核结果见[用户线程测试](../../tests/smp/README.md)。
