# 三架构 Alpine 3.25.1 验收

2026-12-25 的[提交 0380176](https://github.com/Glenda-dev/Glenda/commit/038017659ffa5406121b6ab4e8a37c7eaf8d5183)已在一次独立的 GitHub 克隆中完成 **63 次主验收和 30 次补充启动**。源文件摘要在构建和验收期间保持一致。三种架构运行同一张 GPT 启动盘，使用各自的独立 ext4 根卷。

| 架构 | 引导程序 | QEMU 11.2.0 TCG | 主验收 | 补充 | 主验收记录的系统调用返回 |
| --- | --- | --- | ---: | ---: | ---: |
| ARM64 | BOOTAA64.EFI | virt，Cortex-A72，GICv3 | 21 | 10 | 270,843 |
| RV64 | BOOTRISCV64.EFI | virt，rv64 | 21 | 10 | 269,300 |
| AMD64 | BOOTX64.EFI | Q35，max，现代 VirtIO PCI | 21 | 10 | 272,315 |

每台来宾使用一个 vCPU 和 2 GiB 内存。平台跑在 Glenda 内核上，Alpine 提供原厂动态 BusyBox 1.38.0-r13、musl 1.2.6-r7、OpenRC 和 apk-tools 3.0.12-r0。结果限定于上述 QEMU 配置。宿主没有可用的 /dev/kvm，物理机和 KVM 数据尚缺。

[主报告](alpine-triple-results.json)逐架构保留初始卷、内核、EFI、探针、包版本、系统调用统计和各场景摘要。三次故意缺少根卷的启动没有进入用户态。其余 60 次合计记录 812,458 次系统调用返回，跟踪中没有 ENOSYS。其他应用的诊断独立计数，详见[应用说明](../../tests/apps/README.md)。

| 每架构场景 | 启动数 | 核对内容 |
| --- | ---: | --- |
| system | 3 | 用户程序、OpenRC、登录、同卷重启、缺盘拒绝 |
| recovery | 2 | 写入后切断虚拟机并恢复 |
| N1 | 5 | 受控网络、包签名与安装、同卷重启、失败部署 |
| N2 | 2 | 公网 HTTPS 下载、安装、重启后执行 OpenSSL 3.5.10-r0，重新验签软件包和索引 |
| interruption、dependency、saturated | 各 3 | 传输中断、依赖解包空间不足和满卷，检查候选与上一可用卷 |

[补充报告](alpine-triple-supplement.json)通过 SHA-256 绑定主报告。每架构覆盖浮点和信号、地址转换、向量 I/O、三项模块或授权篡改、容量与校验错误，以及一次写回确认后的切断和恢复。拒绝场景要求在预定阶段停止。重放两套私有原始记录后，公开报告均逐字节相同。

| 核对项 | SHA-256 |
| --- | --- |
| 全部架构的 glenda.img | `26d3b018c27729e48c8906179ee6f55261e8c3e2939b02b40bd9c951a98f1acb` |
| 源文件树 | `d323d6884499e1993b2f396e8eb4ba8c1f83f2a41ca5903dd7ff459996821f89` |
| 主报告 | `43ea1fe43e2d3e1f6840b5acfe7fee02485e645c239e08ee2141bb0eeb5c8670` |
| 补充报告 | `861053479f2360873371b951802659d56a1635b32aecdc06f80b792fa8fac306` |
| [本地私有试用包](../../target/bundles/glenda-alpine-3.25.1-26d3b018c277.tar.zst) | `f1a7a3cadb413fc687a3b6ae9c37ee9a00b7174f735d0c7cb5924bd62d8860dd` |

试用包从实际解压目录分别引导三个目标，核对 PID 1、架构、版本、写入、同步后读回、退出、临时目录清理和原始卷摘要。篡改启动盘后启动器拒绝运行。归档仅供本机使用。它包含测试口令的哈希，未收录登录口令、开发签名种子、原始控制台或抓包。

## 后续独立回归

下列各批都从已推送的 GitHub 提交单独检出，验收时源码干净，运行相同的公网 N2 和故障恢复场景。三架构在每一行共享一张启动盘。每批的主报告与补充报告都从原始记录分别重新生成并逐字节比对通过。各批包含重复场景，按版本分别报告覆盖范围。

| GitHub 提交 | 主验收 | 补充启动 | 主验收系统调用返回数 | 启动盘 SHA-256 前 12 位 |
| --- | --- | --- | ---: | --- |
| [0380176](https://github.com/Glenda-dev/Glenda/commit/038017659ffa5406121b6ab4e8a37c7eaf8d5183) | [63/63](alpine-triple-results.json) | [30/30](alpine-triple-supplement.json) | 812,458 | `26d3b018c277` |
| [6892174](https://github.com/Glenda-dev/Glenda/commit/68921745a402b3875055756578a728ddd99d204f) | [63/63](acceptance/68921745a402/main-public.json) | [30/30](acceptance/68921745a402/supplement-public.json) | 812,812 | `7826c0f26294` |
| [f2ab93d](https://github.com/Glenda-dev/Glenda/commit/f2ab93d3de226c2c9d15f392404220a722a43a91) | [63/63](acceptance/f2ab93d3de22/main-public.json) | [30/30](acceptance/f2ab93d3de22/supplement-public.json) | 812,431 | `c93b8b57f03b` |
| [e6889a0](https://github.com/Glenda-dev/Glenda/commit/e6889a0aee0afd95ce31f3e70ed191cbcac0f2bb) | [63/63](acceptance/e6889a0aee0a/main-public.json) | [30/30](acceptance/e6889a0aee0a/supplement-public.json) | 812,604 | `131b49a2d33f` |
| [0c688a7](https://github.com/Glenda-dev/Glenda/commit/0c688a71fc1ae12a5e2dd9df61edd73cac670752) | [63/63](acceptance/0c688a71fc1a/main-public.json) | [30/30](acceptance/0c688a71fc1a/supplement-public.json) | 812,741 | `37fec06b70fa` |
| [7ea7bda](https://github.com/Glenda-dev/Glenda/commit/7ea7bda89f2df74f81cf3f597bb295e0feb431a6) | [63/63](acceptance/7ea7bda89f2d/main-public.json) | [30/30](acceptance/7ea7bda89f2d/supplement-public.json) | 812,490 | `c1ee02e7f2a4` |
| [cd8c809](https://github.com/Glenda-dev/Glenda/commit/cd8c809f1435f819f1f25625206b38439da5aa9c) | [63/63](acceptance/cd8c809f1435/main-public.json) | [30/30](acceptance/cd8c809f1435/supplement-public.json) | 813,504 | `cf84aac86dee` |
| [54a1641](https://github.com/Glenda-dev/Glenda/commit/54a164109338492aacc97c70a28ff3bec5aabdc7) | [63/63](acceptance/54a164109338/main-public.json) | [30/30](acceptance/54a164109338/supplement-public.json) | 812,853 | `4e52e4ba0659` |
| [3bd6eca](https://github.com/Glenda-dev/Glenda/commit/3bd6eca3558dbdc89593c9bd4f3ceb9123732291) | [63/63](acceptance/3bd6eca3558d/main-public.json) | [30/30](acceptance/3bd6eca3558d/supplement-public.json) | 812,605 | `345575d3da40` |
| [b7b50b5](https://github.com/Glenda-dev/Glenda/commit/b7b50b5aadebe64c69b9a794e846cd69b523bb31) | [63/63](acceptance/b7b50b5aadeb/main-public.json) | [30/30](acceptance/b7b50b5aadeb/supplement-public.json) | 812,278 | `79d2a107887e` |
| [1452272](https://github.com/Glenda-dev/Glenda/commit/145227241f1e5c126402d09f909605868aa33031) | [63/63](acceptance/145227241f1e/main-public.json) | [30/30](acceptance/145227241f1e/supplement-public.json) | 812,293 | `07e93e4b67fc` |
| [891acd1](https://github.com/Glenda-dev/Glenda/commit/891acd1e9e58e89144a39ba9208b80164d9bf02e) | [63/63](acceptance/891acd1e9e58/main-public.json) | [30/30](acceptance/891acd1e9e58/supplement-public.json) | 801,344 | `df9223a71f15` |
| [b778132](https://github.com/Glenda-dev/Glenda/commit/b778132d0d73b979ccc3abd3da78f2eaed6bdb73) | [63/63](acceptance/b778132d0d73/main-public.json) | [30/30](acceptance/b778132d0d73/supplement-public.json) | 802,094 | `8b6cb8fe0458` |

`b7b50b5` 在 2026-12-26 的完整批次中，ARM64、RV64、AMD64 分别记录 270,602、269,370、272,306 次系统调用返回。主验收的原始索引摘要为 `55e6ea08798c0e7a08565a0000698474f9aa32d3203829877e721d054ea31869`。重新验签并重放后，主报告和补充报告的 SHA-256 分别为 `9c1c20b5b859c6d3dae4cddac8ae78d29482d237ae1d882799d800f5cafffb94` 和 `30d210a744efe16d4f01675d18345210ee0a4b057706e5bef3534997b7b581e9`。

该提交的两个早期批次均未计入通过数。首次离线准备缺少 N1 的 file 和 libmagic，后由 [7134e93](https://github.com/Glenda-dev/Glenda/commit/7134e93) 增加预检及缓存准备。第二次只核验了 57 次启动，AMD64 依赖解包与 RV64 传输中断时出现块设备刷新超时。完整批次从 GitHub 重新克隆，原始 ext4 工作层在宿主 tmpfs 中与长时间编译盘隔离，全程保留原来的刷新、期限和重启检查。该环境可检验虚拟机断电恢复，不能推断宿主掉电后的物理存储行为。

另有 [23 次固件与启动检查](acceptance/b7b50b5aadeb/boot-matrix.json)。同一提交另一次构建的镜像 `65c9cf30ad96` 用于[容量拒绝](acceptance/b7b50b5aadeb/arena.json)、[SSH 终端](acceptance/b7b50b5aadeb/ssh.json)、[应用](acceptance/b7b50b5aadeb/web.json)、[七个常用工具](../../tests/apps/apps-replay.md)和[九次性能启动](../../tests/bench/rounds.md)。两次构建的三架构内核可装载段相同，完整字节差异涉及调试路径、派生符号、RV64 EFI 的 CodeView 记录和签名索引。[路径复建测试](../../tests/boot/README.md)记录了后续修复与独立构建的比较方法。

提交 `3bd6eca` 的[固件与启动记录](acceptance/3bd6eca3558d/boot-matrix.json)另计 23 次，涵盖三架构调试版和发布版、多种 vCPU 数量、篡改拒绝和调试器读回。首次 RV64 四核调试引导停留在 EDK II，60 秒未进入加载器。保留[原始串口记录](../../target/validation/boot31/target/attempt-1/reports/glenda-riscv64-uefi/debug/riscv64/boot.log)，SHA-256 为 `590b610d6aaa203c3d674b3958bcd8fc1298fae6e443b2cf651abfab91e0593e`。同一映像的整套重跑通过。该现象仍可能复现。

该提交的 Alpine 首次验收也单独保留。RV64 的 N2 先成功安装 OpenSSL，随后 `apk fetch` 遇到 TLS 连接中断。对照[来宾侧与 NAT 侧记录](../../target/validation/g31/target/reports/alpine/20261225T094409Z-QURsL0VU/main/riscv64/N2/install)，最后一次客户端发送的 1,552 字节已获确认。约 5 秒内没有返回应用载荷，随后 NAT 侧先关闭连接。现有证据无法定位远端原因。表中计数只取原盘重新完整执行的[独立批次](../../target/validation/g31/target/reports/alpine/20261225T095956Z-Yrsjyspm)，三架构均实际联网。复核器重新验证软件包签名，生成的两份公开报告与原件逐字节相同。

提交 `54a1641` 另有一套独立的[固件与启动记录](acceptance/54a164109338/boot-matrix.json)。使用 `1aa353e` 的离线复核器重新读取 23 次原始启动中的 ELF、介质和串口记录，覆盖三架构调试与发布构建、1/4/8 核拓扑、篡改拒绝及 GDB 寄存器检查。矩阵 SHA-256 为 `c81b20968cf8efabfb5acc8a56832e5c381836a738037740c356e0b678b39b1a`。这些启动独立于上表的 Alpine 数据。

另以同一提交为基线，比较启动时串行、4 路及 8 路读取 256 MiB 根卷的[36 次对照结果](acceptance/54a164109338/boot-read-results.json)。三架构分别执行三轮带盘轮换和三次缺盘拒绝。27 次带盘均通过重放、挂载、写入、同步、关机、e2fsck 与离线读回。单核 TCG 和 tmpfs 下，4 路相对串行到达 shell 的中位耗时在 ARM64、RV64、AMD64 分别增加 10.9%、0.3%、24.0%。8 路分别变化 +13.8%、−2.5%、+5.5%。因此保留串行读取。每种配置仅三个带盘样本，未测大卷、KVM 或物理磁盘。[本机实验包](../../target/reports/boot-read/boot-batch.tar.gz)包含两份互斥补丁和重放脚本，SHA-256 为 `d492a8e9fb2c0bc94d4ca78d1c665aee50cc344b69b5a4054716257aca343462`。

`f2ab93d` 的同一映像另有 [18 次应用启动记录](../../tests/apps/integration-results.json)，覆盖 60 个 HTTP 响应和 12 次 OpenSSH 登录。三架构 [本机试用包](../../target/bundles/glenda-alpine-3.25.1-c93b8b57f03b.tar.zst) 的 SHA-256 为 `7f089df1df6a928723f6164c170b862066910c67086f35d1387145fdc24c8a94`。从归档重新解压后分别启动，核验 Alpine 版本、架构、PID 1、同步写入和读回。破坏启动盘内容后，启动器拒绝运行。该归档沿用上面的本机私有分发限制。

`7ea7bda` 的[本机 SSH 试用包](../../target/bundles/glenda-alpine-3.25.1-c1ee02e7f2a4.tar.zst)使用 [7f4f50a 的打包器](https://github.com/Glenda-dev/Glenda/commit/7f4f50a)，未重建已验收的启动盘和初始卷。归档 SHA-256 为 `ccdc931d57bed907d0df1616ae5a48b522e04ecbf0a83e2d3316348f2bd9ff81`。三个目标均从解压目录验证了串口、SSH 伪终端退出码 23、1,024 字节二进制传输、分离标准输出和错误输出、远程命令退出码 37 及临时密钥清理。篡改离线包后，宿主预检和来宾 apk 验签分别拒绝安装。归档沿用上述私有分发限制，未包含后续 PostgreSQL 所需的共享 futex 修复。

`cd8c809` 的[本机 SSH 试用包](../../target/bundles/glenda-alpine-3.25.1-cf84aac86dee.tar.zst)的 SHA-256 为 `c5e000ebee94a52f125c2320ae3125adb0437b56679767053568635d77733594`。从重新解压的只读输入分别运行三个目标，重复了串口、SSH、二进制传输、退出码、两层坏包拒绝和清理检查。离线包供来宾安装 Dropbear，PostgreSQL 从签名的 Alpine 仓库另装。与同盘 [PostgreSQL 验收](../../tests/apps/postgres.md)的 18 次应用引导分开计数。

提交 `891acd1` 的同一张通用盘通过三架构[常用应用](acceptance/891acd1e9e58/apps.json)的 6 次启动和 237 条命令检查，并记录了 [585 个性能样本](acceptance/891acd1e9e58/bench.json)。独立的[应用与 ABI 检查](acceptance/891acd1e9e58/web.json)覆盖 Python、nginx 静态文件、Node.js、OpenSSH 和系统调用。首轮 RV64 更新官方索引连续三次遭遇 TLS 中断，未计入通过数。重跑从新卷开始，18 次启动完成并离线重放。以上工作量均与 63 次主验收和 30 次补充分开计算。

### b778132 的完整镜像与应用

在 GitHub 重新检出该提交后，使用独立的本地开发签名密钥生成三架构通用盘。通过[发布打包器](../../tools/ci/README.md)核对 GPT、ESP、三个 EFI 入口及 75 个内核和模块 ELF。将五项发布文件复制到新目录，核对清单并解压，磁盘摘要与主报告一致。RV64、ARM64 和 AMD64 都从解压盘启动，经 SSH 返回 Alpine 3.25.1 和 apk-tools 3.0.12-r0。实际运行的是本机打包与启动检查，GitHub 手动入口仍在等待工作流合入默认分支。

另外测试了带有三份 Alpine 根卷的[本机试用包](../../target/bundles/glenda-alpine-3.25.1-8b6cb8fe0458.tar.zst)。[试用记录](acceptance/b778132d0d73/trial.json)覆盖串口、SSH、65,537 字节二进制传输、终端退出、断开清理和 GPT、包摘要、签名篡改拒绝。工作卷和本机试用包均不随内核发布。

[常用应用](acceptance/b778132d0d73/apps.json)使用[清华镜像](alpine-mirrors.md)完成 6 次启动和 237 条命令，验证 jq、bzip2、SQLite、curl、Git、wget 和 Lua 5.5。独立的[应用与 ABI 测试](acceptance/b778132d0d73/web.json)有 18 次启动、12 次 OpenSSH 登录。三个目标的 nginx 在安装和重启后均分别提交并完成 13 项文件 AIO。该实现同步处理缓冲读写，再从完成队列领取结果。Node.js 使用 `--jitless`，其 `io_uring_setup` 探测返回 ENOSYS，应用经兼容路径完成 HTTP 验证。主验收的联网安装始终使用官方源。

[三轮基准](acceptance/b778132d0d73/bench.json)有 9 次启动、13 项负载、585 个计时样本。各行取每次启动的中位数，再取三次启动的中位数。QEMU TCG 使用单 vCPU 和 2 GiB 内存，宿主同时有六台源码构建机。热读及覆盖写复用相同文件区间。同步写按操作计时，包含设备和宿主存储开销。

| 架构 | 64 KiB 热读 MiB/s | 64 KiB 覆盖写 MiB/s | 4 KiB 写入并同步 ms |
| --- | ---: | ---: | ---: |
| RV64 | 641.49 | 394.19 | 24.26 |
| ARM64 | 327.58 | 229.71 | 26.18 |
| AMD64 | 400.25 | 269.42 | 25.40 |

## 复现和独立复核

从[构建说明](../../README.md)准备工具和输入，在干净工作树中执行。首次构建去掉 `--offline`。N2 始终要求来宾能经公网访问 Alpine 官方源。离线重放使用原始验收目录，不需要再次发起网络安装。

```sh
bash tests/alpine/verify.sh --offline --amd64
# BATCH 指向上一步打印的私有批次目录
python3 -B tests/alpine/audit.py "$BATCH/main" --authenticate \
    --sha256 "$ACCEPTANCE_SHA256" --output "$BATCH/replay-main.json"
cmp "$BATCH/main-public.json" "$BATCH/replay-main.json"
python3 -B tests/alpine/supplement.py "$BATCH/supplement" "$BATCH/main-public.json" \
    --sha256 "$MAIN_PUBLIC_SHA256" --output "$BATCH/replay-supplement.json"
cmp "$BATCH/supplement-public.json" "$BATCH/replay-supplement.json"
python3 -B tools/alpine/bundle.py "$BATCH"
```

`ACCEPTANCE_SHA256` 取自可信的主报告，`MAIN_PUBLIC_SHA256` 为该公开文件本身的摘要。每次独立构建使用自己的报告和对应的产物目录。本次原始记录保存在[本机批次](../../target/validation/full13/target/reports/alpine/20261225T061331Z-iDcuoTkD)。新的签名密钥、工具链、源码和构建路径都可能改变启动盘摘要。此处证据固定到表中指定版本。后续 OpenSSH 权限分离、ext4 写入优化、来宾自举和 Linux 编译的结论需按各自的提交与产物判断。
