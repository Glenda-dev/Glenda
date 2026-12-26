# Debian glibc 来宾回归

本目录测试 Debian 13 的动态用户空间。先用 [制卷工具](../../tools/debian/prepare.py) 获取签名索引、核对包并生成卷。完整测试要求已配置的服务卷，可用 `--configure` 或按[来宾制卷流程](../../tools/debian/README.md)完成配置，卷中已配置 SysV init、login、cron、apt 和 dpkg，并预置尚未安装的 `hello.deb`。脚本复核相邻 `system/manifest.json` 中的发行版、架构、盘摘要和本地包摘要。签名链验证由制卷工具负责，清单必须来自可信制卷批次。

```sh
python3 -B tests/debian/check.py x86_64 \
  --disk target/debian/services/x86_64/system.ext4 \
  --image target/image/glenda-alpine/release/universal
python3 -B -m unittest discover -s tests/debian
```

`--disk` 指向一个 ext4 文件，`--image` 指向包含 `glenda.img` 和 `boot.index` 的目录。可显式指定新目录 `--output DIR`。默认在 `target/reports/debian/` 下创建独立私有目录。使用宿主 Python、OpenSSL、e2fsprogs、QEMU 和对应的 UEFI 固件。各次启动使用 1 个虚拟 CPU。256 MiB、512 MiB、1 GiB、2 GiB 和 4 GiB 卷分别使用 2、3、4、8 和 10 GiB 内存。完整模式和对应回放只接受 `stage=configured` 的服务卷。脚本还会从源卷读取 `/var/lib/dpkg/status`，核对清单中的全部包及版本、架构和 `install ok installed` 状态。`stage=guest` 的中间产物仍需完成来宾配置。

- A 阶段以 `glenda.log=audit init=/bin/sh` 进入诊断 shell。检查 PID 1、glibc、bash、`/proc/stat`、进程优先级、子进程状态、信号、管道、文件和挂载。用 iproute2 检查地址、MAC、路由和邻居，运行 UDP 环回并通过 QEMU 用户网络访问仅监听宿主回环地址的临时 HTTP 端点。在 `/run` 与 `/tmp` 分别检查命名管道的非阻塞打开、无写者 EOF、PIPE_BUF 原子写、读写双向打开、删除后旧描述符和重建路径的隔离。检查不存在的文件、接口和 HTTP 404。核对预置包的 SHA-256，拒绝无效档案，临时停用远端源并用 apt-get 安装本地包，核对 dpkg 状态、版本和程序输出。
- B 阶段复用同一已刷盘的副本，用 `glenda.log=audit trace=syscalls` 启动原版 `/sbin/init`。等 getty 执行 login 并从跟踪确认关闭回显后，才使用本次随机 root 口令。检查 tty、身份、运行级别、`/run/initctl` 的 FIFO 类型与 root 0600 权限，再次核对 UDP 环回、cron 服务启停、重启后的进程名和可执行路径、持久文件及安装结果，最后执行 `poweroff`。测试只把随机口令的哈希写入临时盘，保留原卷锁定状态。原始串口及输入记录仅保留在私有目录，禁止发布。
- 默认不访问公网。`--live` 在 A 阶段额外检查 UDP 的 `IP_RECVERR` 开关、错误控制消息和空队列，再通过 getent 解析真实仓库地址。通过来宾的 curl 和系统 CA 访问 `https://deb.debian.org/debian/dists/trixie/InRelease`，检查 TLS 和 HTTP 返回，用 Debian 自带的 sqv 和发行密钥环验证签名，并从认证后的正文读取 Origin、Codename。记录原文 SHA-256。该项需要配置卷，回放必须保留同一模式。
- `--shell-only` 允许仅解包卷运行 A 阶段的基础子集，跳过包安装、重启、登录及服务管理。`--legacy` 供 net40 旧内核使用，A 阶段由来宾写入 `/etc/glenda.boot` 和跟踪选择文件以引导 B 阶段。

指定原命令的全部参数，并补上 `--output DIR --replay`，可在不启动虚拟机的情况下复核已通过的报告。回放逐条核对串口命令、带标签的退出码、阶段间卷摘要和 fsck 记录。

结果写入 `report.json`，包含镜像和卷身份、命令检查、观测到的 ENOSYS 编号、串口摘要与阶段状态。进程失败、命令结果不匹配、未刷盘或环境未回收都不能通过。检查子集不能证明完整系统通过。外部仓库安装、真实 DNS 故障、断电恢复、物理机、编译和自举未包含在本回归内。

## 网络权限和 GNU 工具

用已配置的卷单独检查 ifupdown。脚本读取卷清单选择目标架构，按卷大小设置来宾内存，检查同一个环回请求在 root 和非特权用户下的应答，并在关机后核对源盘摘要和副本文件系统。

```sh
python3 -B tests/debian/loopback.py \
  --disk target/debian/services/x86_64/system.ext4 \
  --image target/image/glenda-alpine/release/universal
```

[GNU binutils 验证](binutils.md)在私有卷里用 apt 安装 Debian 签名索引对应的工具，检查现有 glibc ELF 的读写、重启后的产物和程序执行结果。此项不编译应用源码。

## LoongArch64 补充验收

按[制卷说明](../../tools/debian/README.md)准备独立的 Debian forky/testing 卷。将首个参数设为 `loongarch64`，并指定对应的服务卷和四架构启动镜像。该模式要求 loong64、ELF 258、LP64D 动态加载器和 forky 清单，`--live` 校验 forky 源与签名正文中的发行代号。三架构 trixie 的命令和回放格式保持不变。

## 四架构 Debian 实测汇总

[脱敏结果](../../docs/implementation/debian-four.json)覆盖同一通用镜像上的四份配置卷。ARM64、RV64 和 x86_64 使用 Debian 13.8 trixie、glibc 2.41，LoongArch64 使用 Debian testing 的 forky/sid、glibc 2.44。各源卷均已配置 149 个包。每个架构在第一阶段通过 46 项检查，随后在同一工作卷上启动原生 init，经 getty 登录并通过 20 项检查。合计 264 项，包含预期返回错误的反例。

每份记录均包含从 deb.debian.org 实际下载对应发行版 InRelease 的 TLS、HTTP 和 sqv 结果。汇总器还会校对已归档文件的长度、摘要、发行版和架构索引摘要，并调用宿主 gpgv 验签。APT 使用本地 hello.deb 和空软件源安装，重启后重新查询、运行 hello 并执行 dpkg 审计。联网验证的范围是仓库元数据，在线安装由下方独立的 APT 测试覆盖。

本次使用 `cargo xtask --offline media riscv64-linux aarch64-linux x86_64-linux loongarch64-linux --test --disk target/debian/portable --live`，启动盘 SHA-256 为 `d08d68f0370ab05bd06ed0c276ee1e7abe15f076b88f65702876296a8859a27d`。四个架构两阶段均未命中已知启动错误，记录中的 ENOSYS 列表均为空。与[此前同一批源卷的结果](https://github.com/Glenda-dev/Glenda/blob/3e30b79/docs/implementation/debian-four.json)相比，挂载和登录会话已能直接使用新增接口。第一阶段仅开启审计日志，第二阶段开启完整系统调用跟踪。这里的结果只覆盖测试实际经过的路径。

四台来宾在第二阶段各报告一次 mtab 链接迁移、两次 vt100 setterm 提示。AMD64 的调用记录和原卷脚本显示，SysV 将 `/etc/mtab` 从 `../proc/self/mounts` 迁到 `/proc/mounts`，两个路径在当前命名空间指向同一份挂载表。`checkfs.sh` 在检查文件系统前后调用 `setterm --msg`，串口 VT100 不支持这一操作。测试保留这些提示，继续核验登录、服务和挂载状态。

在仓库根目录运行以下命令，使用已保存的私有报告、镜像和卷离线核对公开文件。该流程不启动虚拟机。

```sh
python3 -B tests/debian/test_summary.py
python3 -B tests/debian/summary.py \
  --image target/selfhost-dev/deb41q23 --disks target/debian/portable \
  --added target/reports/launch40/xtDeb41c/added \
  --verify docs/implementation/debian-four.json
```

`--added` 读取四个以架构名和连字符开头的目录，每行一个。脚本固定核对本轮四份 report.json 的 SHA-256。下一轮可以改用四组 `--report ARCH DIR SHA256`，分别提供四个架构和独立保留的私有报告摘要，再将 `--verify` 改为 `--output` 指定新文件。源卷目录按 `ARCH/system.ext4` 与相邻的 system 证据组织，归档 InRelease 必须与实测下载相符。请保留原始 A/B 记录和三份 fsck 记录用于复验，只发布汇总 JSON。

## 在线安装

[联网 APT 测试](apt_online.md)从 Debian 主仓库获取签名索引，安装并运行 tree，再用同一卷重新启动并复查软件包。它独立于上面的本地包回归。[四架构实测摘要](../../docs/implementation/apt-four.json)覆盖 8 次启动。回放还从签名索引逐级检查包内容和已安装 ELF 的摘要。
