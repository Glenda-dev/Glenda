# Glenda UEFI 启动

`boot/loader` 为 AArch64、RISC-V 64 和 AMD64 共用的 Rust `no_std` 应用。QEMU virt 通过 DTB 提供平台信息，Q35 通过 ACPI 与固件的 PCI I/O 协议提供平台信息。固件负责发现 ESP 和启动对应的 EFI 程序。加载器在退出固件服务前设置页表，交接布局遵循 [GBI1](../docs/design/RUST_VERIFIED_CORE_V1.md)。

## 构建与验证

在仓库根目录运行以下命令。三架构命令将三套原生 EFI 程序和共享的 FatELF 文件放入同一张 GPT 启动盘。

```sh
cargo test -p glenda-loader
cargo clippy -p glenda-loader --all-targets -- -D warnings
cargo clippy -p glenda-loader --release --target aarch64-unknown-uefi -- -D warnings
cargo clippy -p glenda-loader --release --target riscv64imac-unknown-none-elf -- -D warnings
cargo clippy -p glenda-loader --release --target x86_64-unknown-uefi -- -D warnings
python3 -B tests/boot/loader_repro.py
cargo xtask media riscv64-uefi aarch64-uefi x86_64-uefi --test
cargo xtask media riscv64-alpine aarch64-alpine x86_64-alpine --test --disk target/alpine --live
```

第一条 `media` 命令运行双模块诊断，第二条运行[常驻系统和 Alpine 验收](../docs/implementation/three-isa.md)。两种产品使用相同的加载器和交接结构。常驻产品另有三个按 ISA 选择的 ext4 数据卷，每台机器挂载自己的可写副本。

ARM64 和 AMD64 原生 PE 加载器的 COFF 时间戳与 FAT 写入器默认使用同一个 UTC 时间点（2000 年 1 月 1 日）。可用 `SOURCE_DATE_EPOCH` 指定 Unix 秒，PE 字段要求无符号 32 位。发布版 EFI 不写入随构建路径变化的 PDB 签名，内核 ELF 仍保留调试信息。上面的重复链接测试在两个空输出目录逐字节比较这两份 EFI，并检查修改时间与越界拒绝。RV64 走 GenFw 转换，三架构共用盘的重新组装另由 [启动验证](../tests/boot/verify.sh) 检查。

| 架构 | Rust 目标 | ESP 回退路径 | 生成方式 |
| --- | --- | --- | --- |
| AMD64 | `x86_64-unknown-uefi` | `\EFI\BOOT\BOOTX64.EFI` | Rust 原生 PE32+ |
| AArch64 | `aarch64-unknown-uefi` | `\EFI\BOOT\BOOTAA64.EFI` | Rust 原生 PE32+ |
| RISC-V 64 | `riscv64imac-unknown-none-elf` | `\EFI\BOOT\BOOTRISCV64.EFI` | EDK II `GenFw -e UEFI_APPLICATION` |

RISC-V 的 `build.rs` 传入 `riscv64.ld`、`--emit-relocs` 和 `--no-relax`。转换前须保留 ELF 重定位记录，GenFw 依此生成 PE 基址重定位。三个架构都使用 release 方式编译加载器。

## ESP 文件约定

`\Glenda\boot.index` 为必需的 JSON 文件，最大 1 MiB。顶层字段为 `version=1`、`abi=1`、`revision=7`、`kernel="kernel.fatelf"`、`sha256`、`approval` 和 `modules`。每项模块包含以下字段。

| 字段 | 约束 |
| --- | --- |
| `id` | 从 2 开始，按数组顺序连续编号 |
| `name` | 唯一，最多 255 字节。各点分段以小写字母开头，后续允许小写字母、数字、下划线和连字符。`boot.index` 为保留名 |
| `mode` | `kernel` 或 `user` |
| `file` | 固定为 `m` 加七位十进制编号和 `.fat`，例如 `m0000002.fat` |
| `sha256` | 整份 FatELF 文件的 SHA-256，小写十六进制 |

内核摘要同样覆盖完整容器。空模块列表写作 `[]`。常驻系统还提供 `bindings`，其中 `catalog` 绑定已解析接口，`routes` 逐项列出调用方、提供者和允许的方法位图。摘要只检查文件与清单是否一致。首主体按[树内装载规范](../docs/implementation/boot-modules.md)独立核验 `approval` 签名，再决定是否执行。

FatELF v1 容器包含一至四个 4 KiB 对齐的 ELF64 小端切片，按机器号递增，最后一个切片结束于文件末尾。内核使用静态 `ET_EXEC`，程序段权限为 R、RX 或 RW。加载器检查两处入口都在有文件内容的可执行段内，清零 BSS。模块必须为 `ET_DYN`，可带 System V 或 GNU OSABI 标记，且须与 FatELF 记录一致。加载器只验证容器、文件摘要和 ELF 身份，保留完整模块供内核按需处理。

## 交接与故障定位

加载器使用独立的 512 KiB 栈解析文件，预留 1 MiB BootData 和 4 MiB BootTables。BootModule 第 1 项是清单，`kind=2`。其余项为 `kind=1` 的 FatELF，最多 127 项。每项独占整页，末页补零，记录保留实际字节长度。Module 范围以 `resource=id` 关联，标志 33 表示只读且可交给初始主体。实际可用数量还受平台内存、内核策略和资源表容量限制。

设 `V=0xffffffff80000000`。内核按相对 V 的偏移装载，`first_pc=V+0x100`。模块虚拟地址位于 `[V+0x20000000,V+0x50000000)`。在 virt 上，串口映射至 `V+0x70000000`。AArch64 从 DTB 识别 GICv3 后，把分发器映射至 `V+0x72000000`，将每个 CPU 的 128 KiB 重分发器区域从 `V+0x73000000` 起连续映射。上述 MMIO 范围仅供核心使用。在 QEMU virt 设备树符合条件时，为块设备[启动诊断](../docs/implementation/boot-modules.md)另保留 V+0x61000000 的一页 MMIO。

常驻系统在上述块设备窗口外还使用 virtio-net、virtio-rng 和 RTC。AArch64 的三个 VirtIO 设备共用一个物理页，间距为 512 字节。RV64 的网卡和随机数设备另映射在 V+0x61800000 和 V+0x61900000。两者均在 V+0x61a00000 提供只读 RTC。

AMD64 仅走 64 位 UEFI，要求四级分页、NX 与 SYSCALL。加载器校验 ACPI 2.0 RSDP 及 Q35 的现代 VirtIO PCI 功能，检查 BAR4 与能力链，启用按槽位授权的设备。块设备和网卡分别在 PCI 设备号 4 和 5，四页窗口位于 `V+0x61c00000` 和 `V+0x61c10000`。本地 APIC 需要 MMIO 时使用 `V+0x61c20000`，x2APIC 使用 MSR。COM1 供诊断串口使用。内核在支持时使用 TSC deadline，其他情况校准本地 APIC 定时器。目前 Q35 仅运行启动 CPU。

`ExitBootServices` 成功后，加载器合并最终内存图与显式保留范围，再启用 RISC-V Sv39、AArch64 EL1h 48 位转换或 AMD64 四级页表及 NX、CR0.WP。调用入口时，前四个整数参数依次为 BootInfo 高地址、有效总长、GBI1 魔数和启动 CPU 的硬件 ID。内核换根时移除过渡跳板的低地址别名。

串口出现 `Glenda UEFI: verified boot payloads` 表示所有清单项校验完毕。`Glenda UEFI: entering kernel` 表示固件已退出，`GLENDA:BOOTINFO` 表示内核已接受交接记录。校验失败时，串口以 `Glenda UEFI failed` 打印原因并停机。在测试镜像中改动模块内容但保留原清单，应出现 `boot payload SHA-256 mismatch` 且无内核入口日志。

## LoongArch64 单核基础启动

`loongarch64-uefi-base` 需要 Rust 的 `loongarch64-unknown-none-softfloat` 目标、`qemu-system-loongarch64` 和 LoongArch64 EDK II 固件。把一对 16 MiB 的 `QEMU_EFI.fd` 与 `QEMU_VARS.fd` 放在 `$GLENDA_EDK2/loongarch64/`。默认固件根目录是 `/usr/share/edk2`。每次启动复制一份独立的变量模板。

```sh
cargo xtask --config loongarch64-uefi-base test
cargo xtask media aarch64-uefi-base riscv64-uefi-base x86_64-uefi-base loongarch64-uefi-base
```

QEMU virt 使用 la464、一个 CPU、1024 MiB 内存和 ACPI。加载器从 `\EFI\BOOT\BOOTLOONGARCH64.EFI` 启动。构建器仅把已链接 ELF 的相对重定位转换为 PE32+ 的 DIR64 项。固件退出后启用双根四级 4 KiB 页表和软件 TLB 重填，内核核对启动寄存器、页表根与 GBI1，切换至独立内核根并启用本地定时器。两个 PLV3 测试主体共享只读代码，分别使用私有栈、控制页和能力表。测试要求加载器按序完成校验，且通过其余架构相同的单核启动、抢占、权限故障、Call、Short、恢复及取消检查，最后出现 `GLENDA:PASS` 并正常关机。此基础产品不包含 SMP、已装载服务或 Alpine。
