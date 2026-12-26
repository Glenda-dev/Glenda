# AArch64 VM1 与 KHI 联合夹具

在仓库根目录运行。需要 Linux 主机、Go、Rust 的 aarch64-unknown-none-softfloat 目标、Clang、LLD、llvm-objcopy、Python 3、cpio 和 qemu-system-aarch64。Linux 使用未压缩的 AArch64 Image，启用 SMP、GICv3、PSCI、initramfs、devtmpfs、网络与 AF_PACKET，并内建 VirtIO-MMIO 的 console、blk 与 net 驱动。镜像不含 KHI 修改。

```sh
bash tests/virtualization/vm1/initramfs.sh target/v1/linux/initramfs.cpio
tests/virtualization/hal/run.sh target/v1/linux/arch/arm64/boot/Image target/v1/linux/initramfs.cpio
VM1_REBOOT=1 VM1_ROUNDS=100 tests/virtualization/hal/run.sh
VM1_ROUNDS=0 tests/virtualization/hal/run.sh
```

脚本先在宿主测试 GIC 源交接，再启动一个 QEMU virt 实例，使用 neoverse-n1、GICv3、VHE 和一个物理 CPU。EL2 夹具直接链接内核的 VM1 核心与机器层。它按顺序运行一次 KHI 硬件互操作程序和默认两轮 Linux，后者在同一物理 CPU 轮转两个虚拟 CPU。VM1_ROUNDS=0 单独检查 KHI。默认 KHI 输入为适配测试程序。若设置 GLENDA_XNU，须指向带 xnu.bin 和二进制 xnu.rx 的已构建 Mach DualQ 测试产物目录，此时额外核验其输出。两种运行均不代表完整 XNU 系统引导。

EL2 夹具和主机 Go 进程通过来宾无法映射的信箱串行交接。Go 进程调用仓库内的 Chimera 客体设备代码，提供一块 16 MiB 内存卷、独立以太网回显对端和控制台输入。Linux 只能通过虚拟设备访问它们。每轮退役后重新清零 512 MiB 来宾 RAM，更新根身份，复用表页和硬件 VMID。卷保留到整个测试结束，第二轮起核验首轮写入的扇区。每轮必须完成双核迁移、通过 sysfs 关闭 CPU1 并确认调度拒绝、重新上线与重新调度、块写入及刷新、64 字节双向以太网帧比对、hvc0 输入输出和客体关机。PL011 仅承载夹具握手与宿主诊断。

第一轮 Linux 在已产生 MMIO 退出、尚未提交完成时暂停至少 100 毫秒。复查计时持续、运行者扣账没有增加，再恢复原请求。设置 VM1_REBOOT=1 时至少运行两轮。第一轮向 hvc0 写入 reset，核对 Linux 的 SYSTEM_RESET 请求和实际根退役。接着以清零的 RAM、新根和相同卷装载原始镜像。其他轮次使用普通回显输入和 SYSTEM_OFF。

本测试绕过 UEFI 与服务装载流程。独立夹具在 QEMU 进程外采用主机内存后备，真实服务的受限 GPA 复制和宿主别名撤回由集成测试覆盖。完整的 Glenda 启动测试位于相邻的 vm1 目录。这里的周期数、延迟和吞吐量不能作为物理硬件测量结果。
