# Glenda Alpine 根卷与用户空间验收 v1.0

> **已冻结 · 2026-12-25**　目标为一个由 defconfig 明确选择的单机 ISA。以下是运行通过判据。归档文件已做静态核对，所有 Glenda 引导、登录、联网和安装项目仍为未测。

## 1 可复核的输入

本版使用 [Alpine 官方下载页](https://alpinelinux.org/downloads/)的 3.25.1 Mini rootfs 作为可替换的首组夹具。下表记录本次实际读取的原始压缩档及校验文件。更换版本时要求同一目标的官方包、仓库分支、版本和信任材料一致，另行记录。仓库镜像实时更新时，保存实际索引和软件包版本，不以重写依赖锁替代追溯。

| Alpine 目标 | ELF machine | 压缩档字节 | BusyBox 的 PT_INTERP | 官方 SHA-256 |
| --- | ---: | ---: | --- | --- |
| x86_64 | 62 | 3722961 | `/lib/ld-musl-x86_64.so.1` | [b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53](https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/alpine-minirootfs-3.25.1-x86_64.tar.gz.sha256) |
| aarch64 | 183 | 4048131 | `/lib/ld-musl-aarch64.so.1` | [ec3045bc27d4fdb0a6f4405f7f8a71058477832225c03f853f062e949d442964](https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/aarch64/alpine-minirootfs-3.25.1-aarch64.tar.gz.sha256) |
| riscv64 | 243 | 3469762 | `/lib/ld-musl-riscv64.so.1` | [a063c755016f21902d3fee36674737e9dffd2008b610eeefe59221512c93cd72](https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/riscv64/alpine-minirootfs-3.25.1-riscv64.tar.gz.sha256) |
| loongarch64 | 258 | 3415246 | `/lib/ld-musl-loongarch64.so.1` | [b4f082b6427563d40c51a951f3125371d3d1d6b89468e88009061bcb5500a3ac](https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/loongarch64/alpine-minirootfs-3.25.1-loongarch64.tar.gz.sha256) |

**已经核对的事实。** 四份压缩档均与对应校验文件一致。/bin/sh 与 /sbin/init 均指向 /bin/busybox，匹配的 musl 解释器、/sbin/apk、证书包与公钥目录存在。包数据库各有 16 个包，未包含 openrc。x86_64 的 /etc/inittab 已引用 OpenRC 的 sysinit、boot 和 default 阶段，串口 getty 示例被注释。因此直接执行 Mini 中的 init 不足以证明完整系统启动。官方 [alpine-base](https://pkgs.alpinelinux.org/package/v3.25/main/x86_64/alpine-base)包含对 [OpenRC](https://pkgs.alpinelinux.org/package/v3.25/main/x86_64/openrc) 等基础组件的依赖。

归档摘要核对不代替独立来源认证。正式测试保留可信渠道获得的发行公钥、发行档签名核验记录和 APK 仓库签名验证。禁止未核验就执行输入。本次只读检查归档，未执行归档内二进制。

## 2 从第一阶段就使用同一类持久卷

按[构建规范](./BUILD_SYSTEM_V1.md)选择一个平台。用 [VirtIO 块与网卡驱动](./CPP_DRIVER_FRAMEWORK_V1.md)、真实 ext4、[原生系统服务](./SYSTEM_SERVICES_V1.md)和 [Linux Persona](./PERSONA_LINUX_V1.md)。固件先启动 Glenda，Rust 从高地址进入。只有 Glenda 内核开始接管后才启动目标用户空间。不能由宿主 chroot、宿主容器、其他 Linux 客体或仿真用户进程直接执行测试命令。

1. 选定全新的专用测试盘，记录逻辑卷身份、块大小、ext4 特性位、日志和初始摘要。准备根目录时保留所有者、权限、链接和必要属性。按目标环境保留动态加载器、libc、BusyBox 和包管理器的发行文件。不得用专用 libc、替换系统调用的 shim 或静态救援程序替代。
2. 引导包必须在根卷挂载前提供运行时、调度、物理分配、设备管理、virtio-blk、存储、VFS 与 ext4。先按分区授权建立逻辑块引用，回放日志并检查挂载，再取得根能力、注册环境、连接控制台、创建 PID 1。拔掉唯一根盘应明确失败，不能自动改走内存根。
3. /proc、/sys、/dev、/dev/pts、/run 按阶段建立真实动态视图。至少提供标准输入输出、可用终端、null、zero、随机源、必要的设备和网络信息。记录每一项由预设还是 init 建立，不能把宿主目录直接透传。
4. 保护原始输入。测试使用独立可写 ext4 盘层。在同一次受控测试中，重启必须重用已经写入并刷新的同一盘层或可验证的等价副本，不能在重启之间重新解包、由宿主注入哨兵或重建软件包数据库。测试结束后的临时盘回收遵守构建规范。

## 3 两次引导的独立门槛

| 阶段 | 必须执行 | 通过证据 |
| --- | --- | --- |
| A1 原厂动态入口 | 以 /bin/sh 为该 Linux 环境的 PID 1，fd 0、1、2 连接可交互控制台 | 记录解释器、auxv、TLS、首个 syscall、/proc/self、真实环境 PID 与用户交互输入输出 |
| A2 Unix 行为 | 现场生成唯一文本，经过子进程、管道、重定向、追加和重新读回，检查退出码、后台任务、终止信号和 wait | 观察真实 fork 或 clone、exec、共享偏移、短读写、EOF、信号中断和子进程回收。另跑专门用例覆盖 fork、CoW 与 rt_sigreturn |
| A3 卷与退出 | 创建硬链接、稀疏文件、扩展属性和原子替换，持久写入本次哨兵并刷新，退出 PID 1 | 监督者回收环境，宿主仍能推进。下次引导核对哨兵、inode 关系和持久结果 |
| B1 原厂初始化 | 在该目标的 ext4 根中用同分支的官方包补齐 alpine-base、OpenRC、登录及所需基础命令。以未替换的 /sbin/init 作为 PID 1 真正重新引导 | 逐项记录 sysinit、boot、default、失败项、挂载和 getty。不能由已登录的宿主代行 init |
| B2 登录与服务 | 在该目标配置的控制台经 getty 和 login 登录专用测试用户，进入 shell，使用授权管理会话执行一项真实服务的启停、状态查询和重启 | 校验会话、前台进程组、TTY 属性、Ctrl-C、输入回显、子进程身份和真实服务进程的状态变化 |

允许准备根目录或通过目标环境的 apk 安装第二阶段基础包。允许对控制台设备名、inittab、fstab、runlevel、网络与专用测试账户做可追溯配置。首轮可排除不存在的硬件服务，必须逐项列明原因，不能屏蔽必要阶段的失败。不得改写原厂 init、OpenRC 或服务脚本来伪造成功。参照 [Alpine 的 OpenRC 管理流程](https://docs.alpinelinux.org/user-handbook/0.1a/Working/openrc.html)。

## 4 两条网络用例均须通过

| 观察点 | N1 可重复的测试网络 | N2 真实外部网络 |
| --- | --- | --- |
| 路径 | 用户进程经 Linux socket、Unix、通用网络服务和 virtio-net 到测试网络 | 同一客体通路，经真实网关或 QEMU 转发访问发行方官方 HTTPS 仓库 |
| 基础网络 | 核实接口、地址、路由、邻居、UDP、TCP 和环回连接 | 核对真实出站、回包、超时与 TCP 重传，不以宿主连通代替 |
| DNS | 受控解析器返回正常、NXDOMAIN 和需要 TCP 回退的结果，验证缓存与超时 | 目标 musl 使用目标 resolv.conf 查询真实仓库域名。不能用 hosts 硬编码代替 |
| 可信安装 | 受控 HTTPS 镜像使用可验证证书和保留官方签名的索引与包，实际运行 apk 更新与安装 | 使用对应版本和架构的官方源，验证系统实时时钟、证书链、主机名和发行签名，执行真实更新与安装 |

两组测试分别使用干净的索引与下载缓存，记录初始未安装的软件包。可用 [file](https://pkgs.alpinelinux.org/package/v3.25/main/x86_64/file) 和 [openssl](https://pkgs.alpinelinux.org/package/v3.25/main/x86_64/openssl) 作为候选，须先检查选定目标架构和实际安装状态。至少一次涉及新依赖。每组核验真实网络请求、安装退出码、版本、数据库、落盘文件、可执行程序输出与重新启动后的可用性。仅用 apk 查询、命中全部缓存或模拟成功不通过。两个测试可以选择不同新包，避免互相污染。

另测 DNS 故障、无默认路由、错误证书、损坏的仓库索引或签名、卷空间不足和中断后重启。必须给出可区分错误，不能关闭 TLS 或包签名检查，不能发布损坏状态。公网不可达时 N2 标明受阻，N1 不能替代它。

## 5 结果与否决项

每次记录目标 ISA、Glenda 修订、产品清单、镜像与盘层身份、硬件或 QEMU 机型、驱动模式、运行日志、实际 syscall 与返回、阶段退出状态、持久化证据及所有配置差异。QEMU、同 ISA 的 Linux 对照与物理机结果分列。要求物理机通过时必须另有实际设备记录。补测写入中断和非干净关机后的日志恢复，不能把正常重启当作断电恢复。

A1–A3、B1–B2、N1–N2 逐项独立判定，缺项、受阻、未测均不记为通过。按[调用矩阵](./LINUX_SYSCALL_MATRIX_V1.md)追踪工作负载出现的缺失行为，明确记录是实现、配置、授权还是设备后端问题。整套 Alpine 用例成功不等于 Sentry 对照全集成功，反之亦然。Docker、其他发行版与其他 Persona 不是本轮交付条件。
