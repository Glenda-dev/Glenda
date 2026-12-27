# 启动阶段的设备中断

这些驱动只服务于启动核已获准的设备。设备的提交、DMA 页和完成项校验仍由队列所有者处理。中断次数不能代替完成项数。每条路径都保留原有的轮询或 CPU 熵源。RV64 的引导 RNG 走核心 IRQ 绑定接口，未向普通主体开放热插拔或外设管理权。

## RISC-V PLIC 和 Arm GICv3

RV64 从 DTB 的 `interrupts-extended` 选择启动 hart 的 supervisor external 上下文。M 模式条目参与索引计算。装入器只交付优先级、使能字和对应阈值与 claim/complete 的寄存器范围。启动时检查上下文没有其他使能源。设备更新 used ring 后，启动核在一个短窗口内只开放 SEIE，临时向量记录 scause 并关闭投递。返回后执行 claim、设备状态确认、complete，最后恢复原使能字、优先级和阈值。

RV64 适配器仅把已核验的独占 RNG 交给启动核的私有 CSpace 和 Notification。0420 绑定时先使阈值等于线路优先级，0421 降低阈值。收到中断后屏蔽通知，保持 PLIC 源使能直至设备 ACK 和控制器 complete。启动核读取通知和 0426 序号，通过 0422 确认并重新启用。最后用 0423 和 0425 分别等待排空和撤销，读回使能字、优先级和阈值，再通过 Finish 取得结果。没有交付其他 hart 的上下文，换核请求返回不支持。任何未证实的停止都阻止启动继续。原有设备复位和 DMA 页常驻规则保持不变。

[PLIC 实测记录](../../tests/platform/plic.json)覆盖默认 IRQ 3、改址 IRQ 6 和每次只产生 8 字节的限速 RNG。第三种配置要求四次独立向量和最终序号 4。每次使用 QEMU TCG 及独立根卷快照。

```sh
work=$(mktemp -d)
glenda --offline --config riscv64-linux image --release --dev-slice --image-dir "$work/image"
python3 -B tests/platform/plic.py --image "$work/image/glenda.img" --report "$work/logs" >"$work/report.json"
python3 -B tests/platform/plic.py --replay "$work/logs" | cmp - "$work/report.json"
```

Arm 非 VHE 启动核复用已初始化的 GICv3。驱动使用 arm-gic 将单一 SPI 路由到当前 PE，在队列提交后短暂开放本核 IRQ。EL1 的本地异常向量先确认事件归属，检查 HPPIR，再经 IAR 领取、设备 ACK 和 EOI。正常返回后屏蔽本核 IRQ，撤销发布，释放 SPI。超时有界且不会报告向量成功。EL2 跳过这一分支。

两条路径都在成功确认后输出 `GLENDA:IRQ virtio-rng` 详细日志。缺少资源时仍可按队列轮询完成。

## AMD64 的 PCI RNG MSI-X 试验

普通构建继续使用 RDRAND。显式设置 `GLENDA_RNG_MSIX=1` 构建 EFI 装入器后，只有已批准且存在的现代 PCI RNG 才会请求一条 MSI-X 消息。UEFI 在启用 PCI Command 之前再次核对能力和资源，表、PBA、ECAM 配置页均由内核保留，GVD1 设备授权不包含这些页。当前仅支持物理目标 APIC ID 小于 255 的平台。

在启动核预算计时器退役后，内核核对 MADT 与 MP Services 确认的 CPU 列表、当前 APIC ID 及 PCI 身份。先屏蔽函数和向量，配置表项 0，再读回队列 0 的向量选择。独立 IDT 门 0xe1 只记录事实，返回后执行本地 APIC EOI。测试检查单个请求的 used 索引、描述符 ID 和长度，屏蔽中断并确认复位之后才归还配置。固定 DMA 页不再分配。测试不会将此设备并入系统熵池。

从工作区根目录执行以下命令。每个镜像使用独立输出目录，QEMU 只写根盘的临时快照。

```sh
GLENDA_RNG_MSIX=1 cargo xtask --offline --config x86_64-linux image --dev-slice --image-dir target/msix-probe
env -u GLENDA_RNG_MSIX cargo xtask --offline --config x86_64-linux image --dev-slice --image-dir target/msix-default
python3 tests/platform/msix.py --arch x86_64 \
  --image target/msix-probe/glenda.img --default-image target/msix-default/glenda.img \
  --root target/alpine/x86_64/system.ext4 --report target/msix-run
```

`--report` 指向新的目录，保留每项串口输出和镜像摘要。也可用 `--case move` 单独检查迁移，或用 `--dry-run` 查看命令。
[实测报告](../../tests/platform/msix-report.json)使用 QEMU 11.2.0、Q35、TCG、单核和 Alpine x86_64 快照。插槽 6 与 13 分别得到 BDF 0x30 和 0x68，均收到向量 225，完成复位后进入 shell。指定零向量时装入器明确拒绝。未配置设备和普通镜像都可进入 shell，未报告 MSI-X 完成。实物、跨 CPU 中断分配和中断重映射尚未验证。
