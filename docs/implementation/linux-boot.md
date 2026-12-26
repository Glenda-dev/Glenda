# Linux 根卷和启动参数

## 选择系统

`--config` 选择构建目标，`--disk` 选择这一轮运行的根卷。更换发行版不需要修改启动镜像或内核配置。四个 Linux 预设是 `riscv64-linux`、`aarch64-linux`、`x86_64-linux` 和 `loongarch64-linux`。它们与原先的同架构预设共用构建图和产物目录。常用入口如下。

```sh
cargo xtask --config x86_64-linux run --disk target/alpine
cargo xtask --config x86_64-linux run --disk target/debian/services/x86_64
cargo xtask --config x86_64-linux run --disk target/debian/services/x86_64/system.ext4 -v
cargo xtask --config aarch64-linux run --disk /path/to/root.ext4 --shell
cargo xtask --config riscv64-linux run --disk target/alpine --cmdline 'console=ttyS0,115200n8 root=/dev/vda quiet'
cargo xtask --config loongarch64-linux run --disk target/alpine --shell -v
```

目录可以直接包含 `system.ext4`，也可包含 `<架构>/system.ext4`。仅用于块设备诊断的非 Linux 产品从目录中选择 `base.ext4`。文件路径不限制文件名。解析相对路径时使用调用者的当前目录。运行前检查 ext4 magic、块大小和镜像长度。若标准目录中有制卷清单，还会检查架构、ELF machine 和整个原始卷的 SHA-256。启动盘只读，根卷按需创建私有稀疏副本。正常退出后副本和临时登录凭据一同删除。需要保留写入时使用[工作卷工具](../../tools/selfhost/README.md)。

发布包的 `run.py` 在解压目录内运行，包内已选好配套卷。当前启动器使用独立的 QEMU stdio chardev，并将其接到串口。终端上的 Ctrl-C 由来宾处理。串口默认执行发行版的 init。对已准备好的登录卷，启动器只在临时层修改 root 密码，并在本地终端显示权限为 0600 的口令文件路径。请从第二个终端读取该文件，登录后执行 `poweroff`。SSH 走本地回环端口、一次性密钥和固定主机公钥校验。SSH 启动脚本需要诊断 shell 和可安装或已安装的 Dropbear。

### 同一启动介质搭配不同的根卷

每条命令只指定一次 `--disk`，即使分写在子命令前后也会检查重复。多架构运行时传共同的父目录，优先使用相应架构子目录中的 `system.ext4`。软链接别名和目标卷各自有清单时，两份清单的架构、发行版和根卷摘要必须一致。带空格的路径请加引号。若内核参数以两个短横线开头，请用 `--cmdline=VALUE`，避免将启动器选项当成内核参数。

```sh
cargo xtask --config loongarch64-linux run --disk target/debian/portable
cargo xtask --config loongarch64-linux run --offline --disk target/debian/portable/loongarch64 --ssh
cargo xtask --config aarch64-linux run --disk "./private disks/other.raw" --shell
cargo xtask media x86_64-linux aarch64-linux riscv64-linux loongarch64-linux --test --disk ./roots
```

同一目录树中的各架构可使用不同的发行版。验收时，指向已准备的 `target/alpine/<架构>/system.ext4` 的链接也可使用 Alpine 的签名基线、网络和故障测试。完整配置的 Debian 卷按清单选择对应验收，原三架构使用 trixie，LoongArch64 单独使用 forky。未识别的盘执行通用启动检查，只验证诊断 shell、挂载、刷盘、关机和源卷保持不变，不代表发行版验收。只要目录中有不支持在线测试的选中根卷，`--live` 就会报错。

常规 `run` 按内核默认顺序启动发行版 init。任意裸盘沿用自己的登录设置。SSH 模式改用诊断 shell 启动临时会话。标准 Alpine 测试卷在 `--offline` 时使用宿主已准备的签名软件包。其他根卷优先使用已安装的 Dropbear 和 dropbearkey，只有经识别且带内置离线包镜像的 Alpine 卷才会从卷内安装。Debian 服务卷需预装 dropbear-bin。

## PID 1 与日志

默认依次尝试 `/sbin/init`、`/etc/init`、`/bin/init` 和 `/bin/sh -i`。只有找不到可执行程序才尝试下一个。旧验收盘里明确写入的、由 root 持有且组和其他人均不可写的 `/etc/glenda.boot` 仍支持内容 `init\n`。Alpine 用 BusyBox init 启动 OpenRC 的 sysinit、boot、default 和 shutdown。Debian 验收卷使用原版 SysV init、getty、PAM 和 cron。可以在串口输入以下命令核对运行状态。

```sh
readlink /proc/1/exe
cat /proc/1/comm
cat /proc/cmdline
cat /proc/stat
cat /proc/sys/kernel/random/boot_id
ip a
dmesg
```

普通日志显示启动阶段、处理器和内存、时钟、校验过的服务、设备、根挂载和 PID 1。时间从本次引导开始计，当前内核在固定大小的 16 KiB 环形缓冲区中保留最近记录。即便串口精简了输出，也可以用 `dmesg` 查阅缓冲区内的详细记录。引导标识由内核在熵源就绪后产生，符合 UUID v4 格式，单次引导期间保持不变。

| 参数 | 行为 |
| --- | --- |
| `-v`、`verbose`、`loglevel=debug` | 打印固件、设备探测、服务绑定、存储事务等诊断信息 |
| `quiet`、`loglevel=quiet` | 隐藏普通初始化说明，保留故障和关键状态 |
| `loglevel=info` | 恢复普通可读日志 |
| `glenda.log=audit` | 供自动验收使用，输出稳定的机器可读标记 |
| `trace=syscalls` | 额外开启逐系统调用跟踪，串口流量较大，计时测试应关闭 |
| `init=/绝对路径` | 明确指定 PID 1，失败即报告错误。路径最多 255 字节，不接受空分量、点分量和重复指定 |
| `--shell` | 启动器添加 `init=/bin/sh`。输入 `exit 0` 可结束此诊断会话 |
| `console=`、`root=` | 当前支持 `ttyS0`，可附 `,115200` 或 `,115200n8`，根设备为 `/dev/vda` |

`--cmdline` 接收最多 1023 字节的可打印 ASCII。启动器不会通过 shell 展开其中的内容。其他未识别的选项按原文留在 `/proc/cmdline`。日志级别按从左到右最后一个选择生效。命令行中的 `-v` 追加在 `--cmdline` 后。自动化脚本与用户启动共用参数编码，不依赖修改生产默认值来启动测试 shell。

QEMU 使用 `opt/glenda/cmdline` fw_cfg 文件。宿主只转义 QEMU 的逗号分隔符。UEFI 装载器优先读取该文件，缺省时读取本机 UTF-16 LoadOptions。共享的 [boot/options](../../boot/options/src/lib.rs) 对参数做边界检查和编码。记录位于只读 BootData 最后一页，标识为 `GCL1`，随后是小端 u32 长度、原始 ASCII 字节和零填充。空白页代表无参数。冻结的 GBI1 头和保留字段保持原状。内核在切换根页表之前校验范围并保存副本。

## ext4 和内存

当前块设备配置将整卷装入连续物理授权区。根设备是完整的原始 ext4 文件系统，扇区内不再嵌套 GPT。使用 4 KiB 块、256 字节 inode 和 16 MiB 内部日志。存储服务在写入前验证组描述符、日志 inode 和数据区布局。仅修改文件后缀或用 truncate 扩大一个现有文件系统不会得到符合这些要求的卷。

| 原始卷 | 预设虚拟机内存 |
| --- | --- |
| 256 MiB | 2048 MiB |
| 512 MiB | 3072 MiB |
| 1 GiB | 4096 MiB |
| 2 GiB | 8192 MiB |
| 4 GiB | 10240 MiB |
| 6 GiB | 14336 MiB |
| 8 GiB | 16384 MiB |

建议使用 [Alpine](alpine.md) 或 [Debian](../../tools/debian/README.md) 制卷工具。自备根目录时，下例生成一个新的 1 GiB 文件，不要覆盖已有卷。根目录中需保留 UID、GID、链接、目标架构的动态加载器和启动所需的程序。

```sh
disk=$(mktemp --suffix=.ext4)
mke2fs -q -t ext4 -b 4096 -I 256 -J size=16 -G 2 -i 16384 \
  -O ^orphan_file,^metadata_csum_seed -d /path/to/rootfs "$disk" 1024M
e2fsck -fn "$disk"
cargo xtask --config x86_64-linux run --disk "$disk" --shell
```

该几何适用于 512 MiB 至 8 GiB 表列容量。256 MiB 紧凑卷使用单独的 `-N 65536` 布局。设备上报的容量与授权大小不一致时，系统在根卷 I/O 之前停止。

## 复验

```sh
cargo xtask --config x86_64-linux test --disk target/debian/services --live
cargo xtask --config x86_64-linux test --disk /path/to/root.ext4
cargo xtask media riscv64-linux aarch64-linux x86_64-linux loongarch64-linux
python3 -B tests/boot/cmdline.py --image target/image/glenda-alpine/release/universal \
    --disk target/alpine --output target/reports/cmdline-01 x86_64 aarch64 riscv64 loongarch64
python3 -B tests/apps/posix_probe.py --image target/image/glenda-alpine/release/universal \
    --output target/reports/posix-01 x86_64 aarch64 riscv64 loongarch64
```

已准备的 Alpine 卷使用原有验收驱动。已配置 Debian 卷运行 [glibc 验收](../../tests/debian/README.md)，包括包管理、登录、服务、写入后重启与关机。没有适配清单的卷运行 [通用启动检查](../../tests/boot/rootfs.py)，要求有 `/bin/sh`、`cat`、`uname`、`readlink`、`sync` 和以 `# ` 结束的交互提示符。这个检查不安装包，不计作发行版验收。

## 混合根卷验收

[实测报告](mixed-roots.json)来自一次完整的 `cargo xtask` 调用，使用同一张带两个 EFI 加载器和 25 份 FatELF 的启动盘。ARM64 的 Alpine 根卷通过七组测试，共 21 次启动。AMD64 的 Debian 13 根卷通过 66 项检查，共两次启动，覆盖系统初始化、服务和本地软件包安装后的重启。两种来宾都访问了真实软件源。

```sh
roots=$(mktemp -d)
ln -s "$PWD/target/alpine/aarch64" "$roots/aarch64"
ln -s "$PWD/target/debian/portable/x86_64" "$roots/x86_64"
cargo xtask --offline media x86_64-linux aarch64-linux --test --disk "$roots" --live
```

`--offline` 要求宿主依赖缓存完整，包括 apk-tools 和签名。首次制卷与联网填充缓存时省略该参数。`--live` 控制来宾联网。验收目录和报告路径由命令打印。保留原始输出和独立记录的两份 SHA-256 后，可在原构建树里离线复核。

```sh
python3 -B tests/alpine/mixed.py --disk "$roots" \
  --image target/image/glenda-alpine/release/universal \
  --report "$DEBIAN_RUN/report.json" "$DEBIAN_SHA256" \
  --report "$ALPINE_RUN/acceptance.json" "$ALPINE_SHA256"
```

[回放工具](../../tests/alpine/mixed.py)重新读取 ESP、FatELF、服务绑定及每个根卷，验证每种发行版的签名、启动记录及退出结果。每个目标架构必须恰好出现一次。该工具单独输出混合结果，完整四架构 Alpine 与 Debian 回放继续各自检查全部架构。请只分享汇总文件，原始串口、凭据和来宾工作盘应留在私有目录。
