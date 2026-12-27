# Q35 块设备的 MSI-X 运行时测试

装入器对获准的块设备[默认优选 MSI-X](msix-preference.md)，`GLENDA_BLK_MSIX=1` 要求严格授权，`0` 用于无授权对照。运行时默认采用[自动协商](automatic.md)，也可显式选择 `glenda.blk.runtime=poll|local|worker|async`。只有自动模式在授权缺失时能于首张票据签发前退回轮询。PCI 根卷的挂载前预读另走轮询。

## 授权与回收

- 装入器排除 ESP，要求 Q35、PCI 段和总线均为 0、唯一获准的现代块设备及已关闭的 MSI-X。发现 DMAR 或 IVRS 时拒绝这一配置，当前没有建立中断重映射域。物理 APIC 目标必须小于 255。
- GHW1 原 RNG 字段保留原布局。只读尾部的 GBMX 与 PLIC 上下文扩展互斥。每份记录按本次启动 nonce、设备角色和 BDF 核对。ECAM、表与 PBA 不落在设备授权页内，两个实例的控制页也须分开。同一实例的表与 PBA 可共页，但字节范围不得重叠。选择独立记录以便同时使用 RNG 和块设备，无需二选一或增加 BootData 页。
- 每个 CPU 使用自己的控制器页表。运行时沿用单一存储租约、同一队列和原有 DMA、代次、票据约束。MSI-X 表项 0 指向实际服务 CPU 的向量 226，RNG 仍使用 225。设备提交后 CPU 执行 STI、HLT、CLI，本地计时器限制等待时间。定时器和 IPI 可以唤醒 CPU，只有匹配的 MSI-X 向量和本核 ISR 位允许收割。驱动继续验证 used ring 与请求状态。
- 完成后屏蔽路由并撤销队列向量，恢复并读回表项和功能控制字，检查 PBA、ISR 和 IRR。无法确认完成或回收时停止，防止未结束的 DMA 请求被重试。公共关闭路径清零控制器页表。未增加新调度策略、DMA 授权或用户态中断接口。

## 运行

准备 Alpine x86_64 根卷、probe-sysroot、QEMU 和 OVMF 后执行。每个用例单独复制根卷，结束后通过 debugfs 回读并对成功用例运行 e2fsck。测试脚本按顺序启动访客。

```sh
work=$(mktemp -d)
build_q35() {
    glenda --offline --config x86_64-linux image --release --dev-slice --image-dir "$work/$1"
}
unset GLENDA_RNG_MSIX GLENDA_BLK_MSIX
GLENDA_BLK_MSIX=0 build_q35 default
GLENDA_BLK_MSIX=1 build_q35 block
GLENDA_BLK_MSIX=1 GLENDA_RNG_MSIX=1 build_q35 both
python3 -B tests/platform/msix_block.py --min-free 6145 \
    --image "$work/block/glenda.img" --default-image "$work/default/glenda.img" --report "$work/grant"
python3 -B tests/platform/plic_worker.py --arch x86_64 --min-free 6145 \
    --image "$work/both/glenda.img" --async-flush --report "$work/async"
python3 -B tests/platform/plic_worker.py --replay "$work/async"
```

授权测试包含无向量、DMAR、无授权严格拒绝、移动 BDF、自动回退、显式轮询、无授权镜像的默认回退。异步测试覆盖四核并发同步、两轮有序脏事务、单核同步与四核工作线程复核。证据限于 Q35 虚拟机。
