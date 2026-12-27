# PCI 根盘 MSI-X 的装入器策略

`GLENDA_BLK_MSIX` 是编译装入器时的环境变量。xtask 通过 Ninja 运行 Cargo 的装入器目标，继承构建环境，Cargo 通过 `build.rs` 跟踪该变量并拒绝非法取值。同一次镜像生成必须留存装入器或整盘摘要。该选择与内核运行模式、挂载前预读、RNG 授权彼此独立。

| 构建环境 | x86_64 Q35 与 LoongArch64 virt |
| --- | --- |
| 未设置 | 仅对清单已申请的块设备执行优选，无此角色时跳过块设备中断发现 |
| `0` | 不申请块设备 MSI-X，供无授权对照和兼容性排查 |
| `1` | 严格请求，固件授权或向量缺失时失败 |
| `prefer` | 完整执行只读发现，满足条件才发布块设备中断授权 |

在 AArch64 和 RV64，`prefer` 不申请 PCI 中断授权，继续由平台的 MMIO 路径决定。AMD64 的独立 `GLENDA_RNG_MSIX=1` 仍对已批准且存在的 RNG 检查向量。RNG 不能替代块设备，也不会随块设备一起回退。

## 如何判读

仅优选模式且在最后的 PCI 身份校验和激活成功后，串口输出 `GLENDA:BLK_MSIX policy=prefer grant=1 reason=available`，或 `grant=0` 与以下原因。

| 原因 | 处理依据 |
| --- | --- |
| no-grant、no-device | 没有授权角色或未发现设备。缺失必需根盘仍由启动流程拒绝 |
| remapping、no-ecam | 未实现对应中断重映射，或缺少 ECAM |
| board、not-q35、apic-id | 平台或 APIC 物理目的地超出支持范围 |
| no-pch、boot-cpuid | PCH 域不完整，或启动核本身无法在调度域外收取中断 |
| pci-domain、no-vectors | 不是段 0 总线 0 下的实例，或缺少 MSI-X 能力 |

`grant=1` 只表示发布了 GHW1 授权。实际中断路径还要看内核绑定、票据归属、设备完成、IRQ 确认和清退。无授权时只有允许轮询的内核模式才能继续。当前没有扩展 GHW1，也没有在轮询路径增加设备访问权。

只接受能力缺失的回退。ACPI 结构损坏、冲突记录、占用中的 MSI/MSI-X、无效 BAR、配置漂移、映射或激活失败均终止。即使授权被抑制，也在装入器内部保留首次读到的能力快照，激活前逐字段复核。未选择在激活失败后再次扫描，因为 PCI Command 的写可能已经生效，必须由原回滚路径处理。这里遵循冻结的 [C++ 驱动框架](../../docs/design/CPP_DRIVER_FRAMEWORK_V1.md) 第 6、7 节，不重发结果不确定的设备操作。

## 验证

在工作区运行以下宿主检查。

```sh
for mode in default 0 1 prefer; do
    if test "$mode" = default; then unset GLENDA_BLK_MSIX; else export GLENDA_BLK_MSIX="$mode"; fi
    cargo test --offline -p glenda-loader --lib --test pci --test acpi || exit 1
done
unset GLENDA_BLK_MSIX
```

来宾验收应保存默认、禁用、严格、显式优选四类独立镜像。在支持的两种 PCI 平台分别比较正常设备、移动 BDF、无向量、只有 RNG 以及同时申请 RNG 与块设备。Q35 另测 DMAR/IVRS，LoongArch64 另测启动核与其他 CPU 的目的地范围。优选模式应核对串口授予原因，显式严格内核模式应拒绝缺失授权。成功访问磁盘的每个用例都应复核读回、文件系统检查与在途数归零。
