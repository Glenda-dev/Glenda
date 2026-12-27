# LoongArch64 virt 的块设备 MSI-X

装入器对获准的块设备[默认优选 MSI-X](msix-preference.md)，`GLENDA_BLK_MSIX=1` 要求严格授权，`0` 用于无授权对照。运行时默认采用[自动协商](automatic.md)，也可显式选择 `glenda.blk.runtime=poll|local|worker|async`。只有自动模式在授权缺失时能于首张票据签发前退回轮询。PCI 根卷的挂载前预读另走轮询。

## 固件和设备

[QEMU virt 生成的 MADT](https://github.com/qemu/qemu/blob/master/hw/loongarch/virt-acpi-build.c) 通过类型 20、21 分别交付 EIO 级联输入及 PCH 消息地址、首源与源数量。这里只支持一个覆盖节点 0 的控制器和一个 MSI 范围。装入器检查版本、长度、重复项、地址、向量边界及 ECAM 冲突。根盘按固件设备路径排除 ESP，再根据批准的角色选择唯一的现代 PCI 块设备。启用总线主控前再次检查同一实例。

GHW1 沿用只读尾部，在 GPMX 扩展中把 PCH 与本次启动的块设备 MSI-X 资源绑定。消息地址只用于设备写入。ECAM 配置、向量表和 PBA 由内核保留。驱动仍使用现有 GVD1 授权、DMA 范围、队列和代次。

## 中断与工作线程

- [PCH-MSI](https://github.com/qemu/qemu/blob/master/hw/intc/loongarch_pch_msi.c) 用消息数据的低八位选择源。内核在 MADT 界限内按实际 CPUID 选取不同的空闲源。IPMAP 影响一组 32 条线路，仅在整组空闲时更改。COREMAP 选择本次执行核。设备消息使用真实固件地址和分配结果。
- [EXTIOI](https://github.com/qemu/qemu/blob/master/hw/intc/loongarch_extioi.c) 重新使能时可能再次投递上游锁存。提交前先在 PCI 消息仍关闭时清除旧 COREISR，确认本核状态与级联输入均已撤销。没有确证时停止。临时启用的虚拟控制器在每次借用后还原。
- IDLE 的等待受本地单次定时器约束。仅在专有入口取得级联 ESTAT 且本核 COREISR 命中已分配源后，才允许收割。队列仍核对完成项。完成后恢复向量和路由，归还先前的 PGDH、PGDL 与 ECFG。公共关闭路径清零私有根。
- 兼容 COREMAP 只支持 CPUID 0 至 3。没有为取得额外目标而全局切换 CPU 编码。更大的拓扑在 `local` 模式拒绝，在 `auto` 模式可明确退回轮询。`worker` 与 `async` 下，其他核保留用户执行与服务能力，通过独立 I/O 邮箱向在线可达核转交。接收者在尝试取得 POLICY 之前处理工单。无本地线路时不撤单重试，无在线目标时拒绝。此配置禁止运行中 CPU 热循环。
- 上述范围限于 QEMU virt。没有启用 DMSI、通用中断重映射或用户态控制器管理权。正常 AMD64 和 LoongArch64 路径共用 PCI 资源核验、向量分配及回收代码。

## 验证

准备 LoongArch64 的 Alpine 基础卷、probe-sysroot 和 UEFI 固件后，顺序执行下列命令。测试使用 1536 MiB 的访客，每次仅操作根卷副本。

```sh
work=$(mktemp -d)
build_virt() {
    glenda --offline --config loongarch64-linux image --release --dev-slice --image-dir "$work/$1"
}
unset GLENDA_BLK_MSIX
GLENDA_BLK_MSIX=0 build_virt default
GLENDA_BLK_MSIX=1 build_virt irq
python3 -B tests/platform/msix_block.py --arch loongarch64 --min-free 6145 \
    --image "$work/irq/glenda.img" --default-image "$work/default/glenda.img" --report "$work/grant"
python3 -B tests/platform/plic_worker.py --arch loongarch64 --min-free 6145 \
    --image "$work/irq/glenda.img" --report "$work/worker"
python3 -B tests/platform/plic_worker.py --arch loongarch64 --min-free 6145 \
    --image "$work/irq/glenda.img" --async-flush --report "$work/async"
python3 -B tests/platform/plic_worker.py --replay "$work/worker"
python3 -B tests/platform/plic_worker.py --replay "$work/async"
```
