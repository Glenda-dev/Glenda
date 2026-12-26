# 在 Glenda 中从 GitHub 源码重建系统

[构建器](rebuild.py)用一台已经可以运行 Alpine 的 Glenda 启动。来宾执行 apk、Git、Cargo、Clang、LLGo、CMake、Ninja、GenFw、sfdisk 和 mtools。宿主准备外部依赖和空白工作卷，运行 QEMU，关机后导出指定的产物，再让固件从新盘引导。ARM64 指令集对应命令行名称 `aarch64`，RV64 为 `riscv64`，AMD64 为 `x86_64`。

## 独立启动大工作卷

[run.py](run.py) 可启动 volume.py 制作的 4、6、8 GiB 原始 ext4 卷。使用与卷匹配的架构和已构建的统一启动盘。请使用未挂载且没有其他虚拟机占用的私有副本。以下示例中的 `$DISK` 是该副本的路径。

```sh
python3 -B tools/selfhost/run.py aarch64 --disk "$DISK" --ssh
python3 -B tools/selfhost/run.py aarch64 --disk "$DISK" --ssh-command 'uname -m; df -h /'
python3 -B tools/selfhost/run.py aarch64 --disk "$DISK" --ssh-command 'cat' <input.bin >output.bin
```

省略 SSH 选项时仍使用串口。默认使用 QEMU 快照，每次退出都会丢弃修改。仅在确实要直接写入该卷时追加 `--persist`，包括按需安装的软件和远程命令产生的更改都会保留。异常断电或强制结束可能使卷需要检查，也可能留下临时授权文件。下次启动遇到已有 `/root/.ssh`（包括符号链接）会拒绝 SSH，不接管或清理用户目录。

SSH 模式需要宿主 OpenSSH 客户端和 ssh-keygen。优先使用来宾已有的 Dropbear。仅在识别出 Alpine 且卷内有完整的 /opt/apk 索引时，才会验签并离线安装 Dropbear 及其依赖。端口只绑定宿主回环地址。一次性客户端私钥留在宿主，通过串口获取服务端公钥并严格校验。会话结束后尝试停止服务、删除临时授权、同步并关机。

`--ssh` 要求交互终端，使用 exit 退出。`--ssh-command` 由来宾 shell 解释一条命令，不分配 PTY，直接传递二进制标准输入、输出和标准错误，正常收尾后返回远程退出码。用单引号阻止宿主 shell 展开变量，敏感数据通过标准输入传递，避免写入命令行。SSH 启动、连接或收尾错误可能返回 255。

### Debian 服务卷

[Debian 服务卷](../debian/README.md)已包含 `dropbear-bin`。无需给账户设置密码。缺少服务端时会关机并提示使用服务卷。启动器不会在 Debian 中调用 apk 或自动安装软件。

```sh
cargo xtask --config x86_64-linux run --disk target/debian/services --ssh
python3 -B tools/selfhost/run.py x86_64 --image "$IMAGE" --disk target/debian/services --ssh-command 'uname -m'
```

`IMAGE` 是包含 `glenda.img` 的启动镜像目录。每条命令只传一次 `--disk`。目录模式优先选择架构子目录中的 `system.ext4`，也可直接传入架构目录。目录模式按卷容量选择内存并始终使用快照。直接传入原始文件时默认分配 16384 MiB 内存，256 MiB 服务卷可显式指定 `--memory-mib 2048`。

文件和目录入口都会核对 `system.ext4` 旁的 `system/manifest.json` 或 `base.ext4` 旁的 `manifest.json`。若通过软链接选择卷，别名和目标各自的清单都要匹配架构和卷摘要，发行版也须一致。带清单的卷只允许使用快照。若需要持久化，请先用 `cp --reflink=auto --sparse=always SOURCE.ext4 work.ext4` 建立独立私有副本，再对该副本使用 `--disk work.ext4 --persist`。

## Alpine 下载源

默认采用官方 HTTPS 源。可在准备根卷、解析自举依赖、运行应用或在线 SSH 测试前设置 `GLENDA_ALPINE_MIRROR`。同一份报告离线重放时保留原设置。

| 值 | Alpine v3.25 下载站 |
| --- | --- |
| `official` | Alpine 官方 CDN |
| `tuna` | [清华大学](https://mirrors.tuna.tsinghua.edu.cn/help/alpine/) |
| `ustc` | [中国科学技术大学](https://mirrors.ustc.edu.cn/help/alpine.html) |
| `nju` | [南京大学](https://mirrors.nju.edu.cn/alpine/) |

```sh
export GLENDA_ALPINE_MIRROR=tuna
python3 -B tools/alpine/fixtures.py riscv64 aarch64 x86_64
python3 -B tools/selfhost/packages.py --plan --output target/plan-tuna
```

`--plan` 下载并验签索引，解析工具链闭包。完整镜像的准备步骤见下文。已缓存的文件会继续按原始摘要和密钥复核，切换下载站不会刷新缓存。比较不同下载站时，使用独立输出目录。镜像中找不到锁定版本时会直接报错，不会改用其他版本或跳过验签。Alpine 发布公钥和 Arch 宿主工具仍从原始来源获取。

在线应用和 SSH 测试让来宾中的 apk 使用选定的 v3.25/main。预先准备的本地软件包和 GitHub 源码克隆分别使用自己的路径。[N2 验收](../../docs/design/ALPINE_ACCEPTANCE_V1.md) 固定检验官方域名的 DNS、TLS 和软件包事务，不受镜像选择影响。执行 `unset GLENDA_ALPINE_MIRROR` 恢复默认设置。

## 准备外部依赖

先将要构建的提交推送到 GitHub 的 [next 分支](https://github.com/Glenda-dev/Glenda/tree/next)。在包含该提交的检出目录中运行。需要[构建和虚拟化工具](../../README.md#host-setup)、OpenSSH 客户端及 ssh-keygen。下面使用当前机器的三架构启动盘作为初始系统。

```sh
set -eu
REV=$(git rev-parse HEAD)
test "$REV" = "$(git ls-remote https://github.com/Glenda-dev/Glenda.git refs/heads/next | cut -f1)"
cargo xtask media riscv64-linux aarch64-linux x86_64-linux
python3 -B tools/alpine/fixtures.py riscv64 aarch64 x86_64
python3 -B tools/selfhost/packages.py
INPUTS=target/selfhost-inputs-"$REV"
python3 -B tools/selfhost/inputs.py --commit "$REV" --output "$INPUTS"
python3 -B tools/selfhost/verify_inputs.py "$INPUTS" "$REV" --source .
```

- [packages.py](packages.py)解析 Alpine 3.25 的 main、community 和完整工具链依赖。用 Mini 中的密钥校验各源和 APK，以带版本的列表写入本地镜像。`--offline` 只使用缓存。第一次准备完整自举时保留三套镜像，标准库依赖检查会逐个验证三个架构的 rust-src 软件包。
- 为 RV64 生成启动程序时，EDK II 的 GenFw 通过 `-luuid` 链接。三套构建环境都包含 `util-linux-dev`，在离线安装后检查 `/usr/lib/libuuid.so`。旧工作卷如果只装有运行库 `libuuid.so.1`，需在来宾里用同版 Alpine main 源补装 `util-linux-dev`，或者使用更新后的包镜像新建卷。
- [inputs.py](inputs.py)从指定提交取得依赖锁，使用本地缓存生成离线 Cargo 源、EDK II 的 GenFw 源码子集和固定版本 LLGo 的三个静态阶段零编译器。输入包括外部工具链。Glenda 的代码、预生成模块、内核、装载器、签名种子和启动盘均不在清单中。构建依赖需要提前填充的 Cargo 与 Go 缓存，缺包时会中止。
- [verify_inputs.py](verify_inputs.py)检查四份锁、编译器摘要、清单本身、每个路径的类型、长度、权限和内容。构建前在宿主和来宾核对同一份清单，工作卷之外的可信摘要可以用 `--sha256` 单独指定。每个正在使用的版本保留独立输入目录。

### 四架构输入与 LoongArch64 构建机

保留旧版三架构输入和默认命令。选择四架构时，请在包含已发布提交的检出目录中使用独立目录。准备好四套 Alpine Mini、宿主 Cargo 与 Go 缓存、受审定的 LLGo 和 EDK II 源码归档，然后执行下列命令。若已有三架构完整镜像，可复用其目录，仅为 LoongArch64 补齐镜像。先前仅用于 SSH 的目录应另存，避免覆盖。

```sh
set -eu
REV=$(git rev-parse HEAD)
MIRROR=target/selfhost-apk-four
INPUTS=target/selfhost-four-"$REV"
export GLENDA_ALPINE_MIRROR=tuna
for arch in aarch64 riscv64 x86_64 loongarch64; do
    python3 -B tools/selfhost/packages.py --arch "$arch" --output "$MIRROR"
done
python3 -B tools/selfhost/inputs.py --four-targets --repo "$MIRROR" --commit "$REV" --output "$INPUTS"
python3 -B tools/selfhost/verify_inputs.py --four-targets "$INPUTS" "$REV" --source .
```

`volume.py` 使用同一个 `--repo "$MIRROR"`。Glenda 自举卷另附 `--extra "$INPUTS"`，Linux 构建卷用 `--linux` 从已验证的完整镜像解析较小的工具集。准备好的卷只包含构建依赖，Glenda 来宾仍需从 GitHub 克隆并检出指定提交。

`glenda-selfhost-3` 校验四套 rust-src 的版本及锁文件、四个静态 Linux LLGo 阶段零编译器和全部文件摘要。LoongArch64 构建机使用 Go 的 `loong64` 和 ELF 机器号 258，生成镜像时使用 Rust 目标 `loongarch64-unknown-none-softfloat`。在来宾中执行 `tools/selfhost/guest-build.sh --four-targets` 构建四架构介质，也可显式列出 `aarch64 riscv64 x86_64 loongarch64`。若在前三种构建机上使用四架构输入但只构建旧架构，请在位置参数前加 `--four-targets`。省略此开关且未选 LoongArch64 时，原三种构建机仍按 `glenda-selfhost-2` 校验。默认无参数的构建目标仍为 ARM64 和 RV64。

LoongArch64 作为构建机时，脚本通过 [本机目标描述](../llgo/loong64-host.json) 为 LLGo 指定 Linux、loong64 和 musl。裸机输出仍由每个服务的目标三元组选择。四目标产物的重启、验收封存及四台独立构建机的汇总步骤见[四架构自举验收](../../tests/alpine/sealed.md)。

## 在来宾内运行

以下命令使用一台 20 GiB 内存、单 vCPU 的 ARM64 构建机。大卷和旁边的凭据文件是私有数据。选择有足够空间的持久存储，构建时也需要临时打包空间。第一次运行请使用全新的工作目录。

```sh
umask 077
BUILD=target/reports/selfhost/"$REV"
mkdir -p "$BUILD"
python3 -B tools/selfhost/volume.py aarch64 --size 8 --extra "$INPUTS" --output "$BUILD/root.ext4"
python3 -B tools/selfhost/rebuild.py aarch64 --memory-mib 20480 \
    --disk "$BUILD/root.ext4" --commit "$REV" --inputs "$INPUTS" \
    --output "$BUILD/first" --show-ssh
```

初始卷含 Alpine、签名仓库镜像与外部依赖。首次构建要求来宾通过 apk 安装 Git 和工具链，请保留 `volume.py` 的默认安装行为。`--preinstall` 只供快速开发测试。来宾经 HTTPS 直接克隆 GitHub，核对远端、提交、干净工作树及 Git 对象。宿主预检之后分支若前移，来宾会从同一远端按已核对的提交取回源码。

引导控制台负责准备网络、校验两个签名索引、用 apk 安装 Dropbear 及其依赖、建立一次性授权和关机。工具链安装、库存核对、源码获取和长时间编译走 SSH。QEMU 只转发宿主回环端口，客户端校验本次生成的主机公钥。`--show-ssh` 在终端输出临时登录命令，可在另一终端运行 `ps`、`df -h /` 和 `tail`。构建期间不要改动源码、密钥或构建输出。会话结束后删除临时登录材料。独立操作一台测试机可用 [OpenSSH 或 Dropbear](../../tests/ssh/README.md)。

首次克隆遇到连接重置、DNS 解析失败或连接超时时，可在原有 900 秒内最多重试两次。任何残留的源码目录都会阻止再次克隆。不会自动删除部分检出，也不会在续建中重试。`git.log` 保留之前尝试的诊断。

`apk-ssh.json` 将工具链事务和清单绑定到本次 QEMU 启动及授权完成时的控制台摘要。老式全串口安装仍按原命令核对。`e2fsck -fn` 即便在跳过日志恢复时也可能退出 0。构建器和复核器都会检查输出并拒绝这种卷。块设备报错或关机失败时保留原盘及私有日志，禁止将其计作有效构建。构建失败后若关机也失败，报告同时保留构建退出码和 `shutdown_failed`。

### 单独复核 SSH 安装和同盘重启

[十二次引导的记录](../../docs/implementation/apk-ssh-results.json)来自 `b7b50b5` 的通用启动盘和更新后的宿主安装器。每个组合使用独立的 4 GiB 卷和 12 GiB 内存。首次启动通过签名索引和 apk 安装 Dropbear 等四个包，再在 SSH 中安装其余工具。三架构的 Linux 工具链各新增 102 个包。Glenda 工具链在 ARM64、RV64、AMD64 各新增 134、133、134 个包。六次重启都没有新增包。来宾在两次启动中都执行了 Git 和对应的 Make 或 rustc，关机后检查安装数据库和临时授权清理。

从仓库根目录使用已准备的固定版本镜像与工具链包运行以下命令。此测试单独覆盖安装，不编译源码。回放要求同一批包、引导盘、原始目录及其同名日志。工作卷在测试结束后删除，数据库摘要和清理结果仅在运行时从盘上读取。

```sh
set -eu
umask 077
OUT=$(mktemp -d)
IMAGE=$PWD/target/selfhost-dev/g36
REV=b7b50b5aadebe64c69b9a794e846cd69b523bb31
for arch in aarch64 riscv64 x86_64; do
    for workload in glenda linux; do
        dir="$OUT/$arch-$workload"
        python3 -B tests/selfhost/install_ssh.py "$arch" --image "$IMAGE" --commit "$REV" \
            --workload "$workload" --output "$dir" > "$dir.log" 2>&1
    done
done
python3 -B tests/selfhost/install_ssh.py --image "$IMAGE" --commit "$REV" --replay "$OUT"
```

### 编译与导出

[guest-build.sh](guest-build.sh)从 APK 的 Rust 源码构建所选目标的 core、alloc、compiler_builtins。使用 Alpine 的原生 rustc 和 Cargo，以 `RUSTC_BOOTSTRAP=1` 开启 build-std。目标私有 sysroot 与原生库分开。随后按需编译 GenFw、树内构建程序、内核、EFI 程序、22 个 Go 服务和两份 C++ 驱动。签名密钥由来宾创建。默认要求全部三架构，也可用 `--targets aarch64` 选择单一目标做排查。

构建用时可能很长。主记录在 `first/git.log`、`first/build.log` 和 `first/report.json`。如果主机构建进程已结束且虚拟机关机，使用同一工作卷、同一提交及同一输入目录，加 `--resume` 和新的 `--output` 目录续建。已有源码包含修改或不是对应提交时会拒绝继续。禁止同时挂载或写入同一工作卷。

若在来宾中构建 Glenda 或 Linux 期间 QEMU 被 SIGKILL 终止，SSH 返回 255，保留整个失败报告目录及未修改的停机卷。构建器会在确认 QEMU 已停止后运行 `e2fsck -fn`，写入 `stopped.fsck` 和 `stopped.sha256`。任一检查失败时请保留现场。可以在完整副本上恢复，原始日志和卷摘要用于审计。续建时同时提供 `--resume --interrupted /path/to/failed-run`，使用新的输出目录。工具核对前次报告、构建日志、串口、工作卷和输入身份。来宾只在旧授权与上次成功写入的一次性公钥逐字节相同、文件无其他硬链接、目录不含其他文件时才删除它，随后生成新的 SSH 凭据。不会修复文件系统或接管其他授权。

复核时按时间顺序对每次失败都提供 `--previous`，保留中断状态和恢复关系。仅允许上述异常出现在非最终记录。最终构建和每个产物的重新引导都必须正常关机。

## 验收边界

通过要求来宾构建成功、串口确认同步与退出、关机后只读 e2fsck 通过。宿主从工作卷按固定名单导出新盘、索引、绑定表、各架构内核和模块文件，校验 FatELF 切片和签名目录。新盘的摘要须与来宾通过 SSH 返回的值相同，并与起始镜像不同。每个目标随后用独立根卷引导，检查 24 个常驻模块、27 条绑定、系统授权、uname、Alpine 版本、apk、写回哨兵和 e2fsck。报告中每个目标必须有独立的 reboot 结果。完整 Alpine 的 21+10 次启动另行执行。

请保留私有目录用于复核。整卷含测试登录材料和新签名种子，不能作为发布附件。导出的 `media/` 不包含密钥、检出目录或原始工作卷。

## 关机后复核

使用同次构建的初始启动盘、完整 ELF 目录、依赖树和已关机工作卷。初始盘如需重建，先保留旧文件及 `bin/glenda-<arch>-alpine/release/<arch>` 中的原始 ELF。下面的命令假定默认构建目录仍保留原件。

```sh
python3 -B tools/selfhost/evidence.py "$BUILD/first" \
    --bootstrap target/image/glenda-alpine/release/universal \
    --disk "$BUILD/root.ext4" --inputs "$INPUTS" --output "$BUILD/summary.json"
sha256sum "$BUILD/summary.json"
```

[复核工具](evidence.py)重新核对源码来源、apk 安装回执和数据库、SSH 构建日志、卷摘要、文件系统检查、镜像与三个新系统的启动记录。首次 ARM64 构建另外通过 SSH 安装了 `util-linux-dev`，该次的 `apk-util-linux-dev.log` 单独计入摘要。新版准备流程已把它列入离线包集合。复核 Glenda 产物时本地 Git 仓库需要保留产品提交对象。工具以该提交的 guest-build.sh 核对停盘脚本，新版须具备来宾逐文件核验记录。早期脚本仅核验锁文件，工具对已停机并核对过摘要的工作卷单独提取 vendor 与 bootstrap，使用原提交的锁文件和保留的输入清单逐文件复核。这只能证明停机时的依赖状态。公开结果以 guest_verified_inputs 和 stopped_inputs_rechecked 区分两种核验。封存介质的独立验收只需已固定的复核摘要和产物，无需再访问构建源码仓库。

若编译失败后使用过 `--resume`，把成功的目录作为第一个参数，按时间顺序为每次失败添加 `--previous 目录`。前次退出与后次启动的工作卷摘要必须一致。Linux 编译使用同样的命令，省去 `--inputs`，将 `--disk` 换成 Linux 工作卷。可用 `--sha256` 提供另存的最终 `report.json` 摘要。公开摘要是本机记录的复核结果，不能提供远程证明。请勿公开原始工作卷、凭据或私有日志。

## 在 Glenda 中挑战编译 Linux

独立准备 Linux 6.12 官方源码和第二份工作卷。下例构建 ARM64 的 tinyconfig Image，AMD64 可使用 `x86_64` 构建 bzImage。RV64 使用 `riscv64`，构建脚本选择 Linux 的 `ARCH=riscv`、RV64I、MMU 和 SBI，输出 S 模式的 Image。LoongArch64 使用 `loongarch64`，准备完整离线镜像时显式指定 `packages.py --arch loongarch64`。更换架构时同时更换卷、来宾和下方引导检查参数。配置和所有中间文件都留在该工作卷。

```sh
python3 -B tools/selfhost/linux.py
python3 -B tools/selfhost/volume.py aarch64 --linux --size 6 --extra target/linux-inputs \
    --output "$BUILD/linux.ext4"
python3 -B tools/selfhost/rebuild.py aarch64 --memory-mib 15360 --linux \
    --disk "$BUILD/linux.ext4" --commit "$REV" --output "$BUILD/linux-first" --show-ssh
```

这里的两个 `--linux` 选项分别选择工作卷中的软件包和要运行的构建脚本。卷工具调用 Alpine 原生 apk，按 [Linux 所需的顶层工具](packages.py)重新解析指定架构的依赖。它从已签名的两份原始索引、完整镜像的清单及包文件核对候选版本、摘要与签名，保留原始索引，按版本写入 `/opt/apk/packages.txt`。该选项不能与预装合用。来宾自行安装编译器、链接器、Git、Dropbear、Python 和构建工具。完整的 Glenda 工具卷也可用于 Linux 构建。

以本次 Alpine 3.25.1 镜像为例，四种架构各选中 110 个包。LoongArch64 压缩包约 265 MiB，安装约 775 MiB。AMD64、ARM64、RV64 的 apk 文件合计分别约为 280、264、287 MiB，索引所列安装大小约为 798、749、797 MiB。这些是解析软件包得到的体积，未计入源代码、文件系统开销和产物。来宾实际新增数量还受基础系统中已有包影响。此前的 ARM64 长构建使用完整工具卷，保留当时记录。

[linux-build.sh](linux-build.sh)在来宾内复核压缩包、解包、运行 tinyconfig、olddefconfig 和 LLVM 构建。最终检查 Linux 配置、ELF64 机器号、可执行入口和启动镜像头。宿主从关机后的卷导出 .config、vmlinux 与 Image、bzImage 或 vmlinux.efi，逐份比对导出文件、卷内校验表和 SSH 日志中的 SHA-256。编译成功只证明产物生成和格式检查，不包含引导 Linux 的测试。

### 独立检查 Linux 的启动入口

可在构建机正常关机、完成导出和证据复核之后，用[初始化检查](../../tests/selfhost/linux_entry.py)单独启动 Linux。输入为 `linux/` 中的 `.config`、`vmlinux`、架构对应的启动镜像和 `SHA256SUMS`。下例从已核验的 SSH 构建日志末尾取三行校验记录，避免从待测镜像自身选取预期值。

```sh
set -eu
RUN="$BUILD/linux-first"
anchor=$(tail -n 3 "$RUN/build.log" | sha256sum | cut -d' ' -f1)
python3 -B tests/selfhost/linux_entry.py "$RUN/linux" --arch arm64 --sha256 "$anchor" --output "$RUN/entry"
```

| Glenda 来宾 | `--arch` 取值 | Linux 镜像相对路径 | 独立启动条件 |
| --- | --- | --- | --- |
| aarch64 | arm64（默认） | arch/arm64/boot/Image | virt 与 Cortex-A72 |
| riscv64 | riscv | arch/riscv/boot/Image | virt、RV64 与默认 OpenSBI |
| x86_64 | x86_64 | arch/x86/boot/bzImage | pc 与 max，QEMU 的 SeaBIOS 和 Linux boot ROM |
| loongarch64 | loongarch | arch/loongarch/boot/vmlinux.efi | virt、la464、EDK2 和 loongarch64-linux-gnu-{nm,gdb} |

LoongArch64 使用 Linux 的 `ARCH=loongarch`。在 tinyconfig 基础上启用 EFI_STUB，关闭 EFI_ZBOOT、RELOCATABLE 和 RANDOMIZE_BASE。独立引导前校验 Linux PE 标记、机器号、EFI 子系统、物理装载偏移、ELF 虚拟入口和对应的 64 字节。QEMU 的 `-kernel` 向 EDK2 提供未压缩的 EFI 文件。沿用 Glenda 的固件查找规则，变量存储只使用临时副本。

检查程序先复核三份文件的摘要、内核配置、ELF 及镜像头。RV64 还校验双 magic、装载偏移、映像版本及与 ELF 可执行入口一致的首 64 字节。它用单核 QEMU TCG 和 512 MiB 内存直接启动 Linux，未接入磁盘、网络或 initramfs。GDB 经私有 Unix 套接字依次观察 `start_kernel`、`rest_init` 和 `kernel_init`，要求三个程序计数器逐一匹配符号表。随后停止这台独立虚拟机。该检查验证固定虚拟地址的 Linux 6.12 内核已开始初始化，不涉及 Linux 用户态。Glenda 的自举重启仍单独使用 UEFI 和 FatELF。

[宿主预检](../../docs/implementation/linux-entry-host.json)记录了三种镜像的哈希和实际观察到的入口。三者均用宿主 LLVM 编译 Linux 6.12，各自重复一次增量构建，三份校验值保持一致。其用途是核对构建配方、导出格式和入口检测方法。Glenda 来宾编译需单独提供 GitHub 检出、来宾内 apk 安装、SSH 日志、停机卷和产物复核记录。

## 三台构建机的汇总复核

三台来宾分别在各自的卷中从 GitHub 克隆同一提交。为每份产物单独运行上面的停机卷复核，保存 `summary.json` 及其可信 SHA-256。汇总工具从这些已核验的摘要开始，不接触运行中的工作卷。以下为 Bash 示例，`$ARM`、`$RV`、`$AMD` 分别指向相应构建成功的输出目录，各个 `*_PIN` 均来自先前独立保留的摘要。

### Glenda

先对每张来宾产生的 GPT 盘执行[原盘验收](../../tests/alpine/sealed.md)，分别保留批次目录和 `sealed-public.json` 的 SHA-256。再用[三架构复核器](../../tests/selfhost/glenda_matrix.py)核对来源、工作树、构建输入、三架构 ELF、独立重启及主验收和补测。只有三张盘各自经过全套验收才会写入汇总。

```bash
python3 -B tests/selfhost/glenda_matrix.py \
  --run "$ARM/media" "$ARM/summary.json" "$ARM_PIN" "$ARM_BATCH" "$ARM_SEALED_PIN" \
  --run "$RV/media" "$RV/summary.json" "$RV_PIN" "$RV_BATCH" "$RV_SEALED_PIN" \
  --run "$AMD/media" "$AMD/summary.json" "$AMD_PIN" "$AMD_BATCH" "$AMD_SEALED_PIN" \
  --output "$BUILD/glenda-public.json"
```

### Linux

默认使用三份 Linux 构建目录及其对应的停机复核摘要。四构建机模式在下方定义 `runs` 后追加 `runs+=(--four-builders --run "$LA/linux" "$LA/summary.json" "$LA_PIN")`，三条命令使用同一组选项。四份证据要求相同的 Git 提交和源码树。Linux 单卷复核继续使用 `evidence.py`，不传 Glenda 专用的 `--four-targets`。下列命令分别核对三组编译产物、直接引导独立的 Linux 内核、重放已有的 GDB 记录。`LINUX_PIN` 为第二步结束后另存的 `linux-public.json` 的摘要。

若构建曾中断，生成各自的摘要时请按时间顺序传入所有 `--previous` 目录。复核器要求每次标记为 `interrupted` 的尝试都有停机卷检查摘要，且下一次尝试的 `recovered_from` 与该次报告摘要一致。仅有 SSH 退出码 255 不能判定虚拟机被强制停止。

```bash
runs=(
  --run "$ARM/linux" "$ARM/summary.json" "$ARM_PIN"
  --run "$RV/linux" "$RV/summary.json" "$RV_PIN"
  --run "$AMD/linux" "$AMD/summary.json" "$AMD_PIN"
)
python3 -B tests/selfhost/linux_matrix.py check "${runs[@]}"
python3 -B tests/selfhost/linux_matrix.py boot "${runs[@]}" --batch "$BUILD/linux-entry"
python3 -B tests/selfhost/linux_matrix.py replay "${runs[@]}" --batch "$BUILD/linux-entry" --sha256 "$LINUX_PIN"
```

[复核器](../../tests/selfhost/linux_matrix.py)要求源码归档、配置、vmlinux 与架构引导文件均匹配构建记录。直接引导不附加磁盘或网卡。三处断点证明内核运行到 `kernel_init`，这项检查不包含 Linux 用户空间。可分享的汇总文件为 `glenda-public.json` 和 `linux-public.json`。私有目录保留在本机。
