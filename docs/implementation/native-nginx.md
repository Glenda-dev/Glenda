# 原生 Nginx 的分阶段验证

本记录按 [Nginx 验收 §4–5](../design/NATIVE_NGINX_ACCEPTANCE_V1.md) 和 [libc 并发反例](../design/LIBC_POSIX_V1.md) 区分应用实跑、服务级故障实验和未验项。基线为 `e8db4558ec15008d36533445ddfbd540694086e6` 加本轮工作区修改。不同编号试次包含不同阶段的改动，不能仅靠基线提交重建二进制。原始运行目录在 `target/v1/evidence/`，以下用目录短名引用。所有来宾结果均为仿真。

## 环境与复现

- QEMU 11.2.0，A、B、C 同 ISA，每台 1 个 vCPU、2048 MiB。x86_64 为 q35/max，AArch64 为 virt/cortex-a72，RV64 为 virt/rv64，LoongArch64 为 virt/la464。A/B 持有共同的 256 MiB 测试后备。CPU 上下文跨同一配置恢复，LoongArch 使用标量配置。没有测异构迁移、物理 RDMA 或裸机时延。
- [交叉编译脚本](../../tools/native/target.sh) 以 Clang 的 `<isa>-unknown-glenda`、独立 sysroot 和 `/lib/ld-glenda.so.1` 装入应用。RV64 使用 rv64gc/lp64d，可迁移 LoongArch 禁用 LSX、LASX。musl 1.2.6 源归档 SHA256 为 `d585fd3b613c66151fc3249e8ed44f77020cb5e6c1e635a616d3f9f82460512a`，Nginx release-1.30.9 为 `094e0ead4fe1ee1b8de0b752179edb991c0d75e93a9b76b31d9f982f2b3c760f`。差异生成见 [musl.py](../../tools/native/musl.py)、[nginx.py](../../tools/native/nginx.py) 与 [用户态桥接](../../runtime/native/musl/)。Nginx 开启 threads 和 debug。mallocng 数据组在迁移配置下来自共享堆的 8 MiB 子区，应用直接 mmap 仍走内存服务。
- [服务配置](../../tests/native/nginx/nginx.conf) 使用前台 master、一个 worker、两条 files 线程、队列上限 32、epoll、aio threads、端口 8080。两种 sendfile 配置分别打包、冷启动。Portal profile 0 使用 TLS 1.3，profile 1 在专用隔离试验网启用 RC。Linux RXE 适配器提供试验设备。Glenda 来宾执行认证、服务与 Nginx，C 持有卷与 TCP。原生应用没有 Linux Persona 依赖。
- 输入卷使用长度 262181 的 `blocks.bin`，第 i 字节为 i mod 251，另有 199 字节的 [index.html](../../tests/native/nginx/index.html)。每个试次重建来宾和卷，未逐出宿主缓存。不能把新试次等同于物理冷读。

准备好 Glenda 签名模块及四架构节点根、[隔离 RNIC 环境](../../tests/cluster/rnic/README.md) 和源归档后执行以下命令。变量 `nodes`、`rxe`、`glenda` 指向对应的目录或可执行文件，`work` 是单独的工作目录。

```bash
tools/native/build-web.sh "$musl_archive" "$nginx_archive" "$work/web"
for arch in aarch64 x86_64 riscv64 loongarch64; do
  for mode in off on; do
    for profile in 0 1; do
      extra=()
      if [[ $profile == 1 ]]; then extra+=(--allow-isolated-rc); fi
      python3 -B tests/cluster/run.py "$arch" --glenda "$glenda" \
        --root "$nodes" --rxe "$rxe" --cold-only --timeout 220 \
        --workload nginx --web 12 --web-root "$work/web/sendfile-$mode" \
        --profile "$profile" "${extra[@]}" --report "$work/trial-$arch-$mode-$profile"
    done
  done
done
python3 -B tests/cluster/web_report.py --matrix "$work"/trial-* > "$work/audit.json"
go test -race -count=1 ./services/unix/unix-{files,socket,process}/guest \
  ./services/management/{nginx,control/migration,asyncfile,wait} ./services/network/portal/...
```

[复核器](../../tests/cluster/web_report.py) 重新读取每份 membership.json、三个 fresh-N.log、fresh-evacuation.jsonl 和 e2fsck.log。输出包含各原件摘要、A/B 启动代次、应用、映像、计划和控制记录摘要、用户任务号、日志行、等待代次、查询 Op、文件进度与连接字节。日志中的本地行号从 1 开始。历史材料只有加 `--historical` 才允许缺少受控的并发观测。

## 单机

[回归驱动](../../tests/native/suite.py) 接收 Buildroot 的已编译 SDK、新报告目录和 Glenda CLI 路径。每项从相同配方重新装配不同参数、程序或权限的四片系统，先核验内核的 FatELF 构建记录，再检查各 ISA 的观察结果。

```sh
GLENDA_XTASK="$glenda" tools/buildroot/build.sh "$buildroot_archive" "$work/br" "$sources"
python3 -B tests/native/suite.py "$work/br/output/glenda" --glenda "$glenda" --report "$work/native" --measure
python3 -B tests/native/report.py "$work/native" > "$work/single.json"
```

### 新克隆复验 br7

从 GitHub 独立克隆 `81d7aabb3316a2127f02ec6e530390cb29f6da86` 并核对工作树后，在新目录离线构建 Glenda CLI 和 Buildroot 自定义目标。四个目标使用相同的 musl、BusyBox、Nginx 源归档。编译期类型核对结果与[既有四片视图](./native-views.json)逐字节一致。该提交含 C8，尚不含下文单独测试的静态 musl 扩展。

[共享根结果](./native-rootfs7.json)记录 7,087,260 字节的 `glenda.cpio`，SHA-256 为 `f6079341c78938d9da023c67984fb1497ecc3db64ab5626e771aac14c6494d5b`。[归档复核器](../../tests/native/rootfs.py)从最终 newc 数据重读 6 个 FatELF，逐一比较 24 个 ELF 切片的元数据、原字节和清单摘要，另核对 13 个单份共享文件及条目权限。仅在内存副本上改写路径、权限、切片数量、机器号、偏移、间隙、内容、共享配置和尾部，九份均被拒绝。各启动用例独立装配，不能用共享根摘要替代其 ESP 摘要。

[39 组整机记录](./native-single7.json)全部使用同一内核 FatELF。首轮离线缓存缺少 EDK II 归档，read、start、dynamic、threads 在装配前中断。补入经固定摘要核验的 edk2-stable202611 归档并构建 GenFw 后，另 35 组完成，上述四组从同一 SDK 重跑通过。合并复核含 31 组功能与拒绝用例、8 组测量，每组覆盖四架构。保留原日志和错误记录，复核时把重试目录放在最后。

- [12 组拒绝](./native-denials7.json)逐日志比对每个 ISA 的启动、退出、请求数和预期错误。时钟域不兼容时用户程序未执行。worker 初始化错误还须依次看到 fork、指定错误、worker 被回收以及 master 报告不可重生，且没有 master 退出。
- [HTTP 和生命周期](./native-http7.json)复核 sendfile 关闭和开启时的两个响应体摘要、范围、404、同连接文件版本及后续新连接。对照原始 B2 日志确认两条独立线程的 I/O、eventfd 和 epoll。另在两次独立冷启动中检查日志重开、worker 强制退出、替代 worker 的范围响应及 QUIT 或 TERM 后回收。此处不将单机替代 worker 计为迁移成功。

```sh
python3 -B tests/native/rootfs.py "$work/br7/output"
python3 -B tests/native/report.py "$work/suite7" "$work/suite7-retry"
python3 -B tests/native/report.py --denials "$work/suite7"
python3 -B tests/native/report.py --http "$work/suite7"
```

### 静态 musl 与动态回归

使用 br7 的源码基线和经校验的 musl 1.2.6，另建四片 SDK。每片调用 [build-libc.sh](../../tools/native/build-libc.sh) 和 [build-probes.sh](../../tools/native/build-probes.sh)，在独立工作树叠加本节的原生装载和 Execution 变更。此轮未重建 BusyBox 或 Nginx。构建命令和部署声明见 [SDK 说明](../../tools/buildroot/README.md)，[复核器](../../tests/native/static.py)按同一内核 FatELF 核对[四架构记录](./native-static.json)。

- 静态 `/init` 使用 ET_EXEC，无解释器、动态段或根目录共享库。初始 TLS 模板 4 字节，另有 8193 字节清零区。首线程在线程指针建立前从零填充堆顶保留空间。夹具核对一次构造、独立线程 TLS、信号处理和 errno 恢复、pthread 创建与回收以及堆分配。四架构各 38 次请求，退出 0。
- 保留服务声明并移除静态运行时声明后，同一 ELF 退出 126，服务请求数为零。将信号入口改名、TLS 长度改为 1 MiB 加一字节，分别在用户入口前拒绝。启动索引的批准签名改动和缺失另作独立校验。
- 动态 musl 和动态 pthread 分别启动，要求解释器实际运行、用户标志出现且退出 0。将同一动态 ELF 声明为静态的试次必须在用户入口前拒绝。Nginx 动态验收仍单列在 br7。

### 新克隆复验 br8

从 GitHub 另行克隆并检出 `970231a95a7e213259766d71aad1dfb92f1b1076`，构建前后工作树均干净。使用同一提交构建的 CLI、经过固定摘要核验的离线源码与 Buildroot 自定义目标。该轮不含下文的迁移测试停点。四片各自建立静态库、共享库和探针，默认系统根保留动态 BusyBox 和 Nginx。

[br8 归档核验](./native-rootfs8.json)从 7,087,164 字节的最终归档重新读取 24 个 ELF 切片、13 个共享文件，逐项比对通过，九个修改副本均拒绝。SHA-256 为 `6ddb78e275cdf9db04bf7fe8b6b9ca83d2e24e5e47ac7e2da8af1c3c0d18f8d4`。与 br7 逐字节相同的部分包括四片类型视图、动态加载器、libprobe 和共享文件。两个构建目录下的 BusyBox 含不同的编译时刻，Nginx 的 `-V` 记录不同的绝对编译器路径。因此本轮的证据仅覆盖此归档，不能据此推断跨目录可重现。

首轮缺少 LoongArch64 的本地 UEFI 变量文件，其来宾没有启动。将本机固件与 br7 的缓存逐字节核对后补入新的本地缓存，从第一项重新测试，保留首次运行错误日志。[br8 的九组四架构记录](./native-static8.json)经独立复核逐字节一致。七组暂存树中的每个应用 ELF 均与前述独立 SDK 对应切片相同，另两组仅改变启动索引。结果如下。

- 静态 musl 每片 38 次请求，退出 0。保留同一程序但撤去静态声明时退出 126，零请求。签名损坏、缺少签名、信号入口改名、TLS 超限和动态误标均在用户入口前拒绝。
- 动态 musl 每片 16 次请求，动态 pthread 每片 280 至 283 次请求。八次均实际运行解释器并退出 0。br8 此轮未复测 HTTP 吞吐和延迟。

```sh
python3 -B tests/native/rootfs.py "$work/br8/output"
python3 -B tests/native/static.py "$work/br8-static" --glenda "$glenda" --sdk "$work/br8/output/glenda"
python3 -B tests/native/static.py "$work/br8-static"
```

### 共享根跨目录重建

在 `970231a` 的两份独立源码树上叠加相同的 [BusyBox](../../tools/native/build-busybox.sh) 和 [Nginx](../../tools/native/build-nginx.sh) 构建改动。两份输出目录名长度不同，分别从空目录使用同一组固定版本工具和源码包构建。BusyBox 版本行保留上游版本和归档时间 `2026-05-13 02:21:49 UTC`。Nginx 配置行的编译器为 `./glenda-tools/cc`，四片实际驱动的版本查询均返回 Clang 23.1.7 及相应的 Glenda 目标。

[逐字节复核](./native-rootfs-rebuilt.json)比较四片 BusyBox、Nginx 等共 24 个 ELF、13 个共享文件、构建清单、类型视图及完整的 7,087,196 字节 cpio。两份归档的 SHA-256 均为 `66450df8bac7836861939eff23e5cb32b21ff939e5acf3b535c7ae6306663246`。用相同目录冒充两次构建、比较未修复的 br7 和 br8 均被拒绝。此项仅检查构建，未将前面 br8 的启动结果计作此版启动。复现命令见 [跨目录重建](../../tools/buildroot/README.md#跨目录重建)。

### 先前单机试次

`br6` 的共享原生系统根共 7070604 字节，SHA256 为 `84cb2bdae22db125e3ef1244ec5678a56404da786c9b21d7efea9dd0f193899e`。清单检查通过后，四片加载器中的一般 Invoke 和 0407 停点均与编译所得两段汇编逐字节相符。旧清单只期待一次陷入，因此该轮首次打包后的检查失败。现有检查仍拒绝任何未识别的陷入。注意验收的单项镜像会调整 argv、权限和入口程序，其单项摘要另存。

本轮 `suite6` 与 `final6` 组合的 31 个单机用例均在四片复验通过，其中 12 个是拒绝用例。首轮启动参数检查将以双横线开头的版本特性解释成了命令选项，修复为 `--expect=值` 后用同一内核重跑了 nginx-V、web、send。调试日志中，HTTP 检查等待所有已入队编号各自出现一次回调，并要求数字后出现完整分隔符。`br6` 常规构建没有上游调试任务号，该检查只在带调试日志的试次触发。

`dynamic`、`threads`、`tls`、`pthread`、`fork`、`reuse`、`ports`、`limits` 八组各四片均退出 0。动态夹具覆盖启动、标准流、TLS、共享 libc、运行时加载和退出。N0 观察通过。N1 仍有下表列出的跨机及注错缺口，故后续阶段只报告各自的观察结果。

| 项目 | 已验证的路径与范围 | 尚缺 |
| --- | --- | --- |
| C1 | [四片类型视图](./native-views.json)、动态依赖与实际加载、131 个 UnixError、每片 218 个头文件 | 每项导出符号的运行时行为，及服务绑定实时消费视图摘要 |
| C2 | pthread 夹具的 errno、TSD、取消清理和 once 重试，四片跨机清理一次、TSD 析构两轮 | 全部清理阶段中断与恢复 |
| C3 | 单机和跨机 ERRORCHECK 重入 EDEADLK、异主 EPERM、原主解锁 | 多次往返和进程共享锁 |
| C4 | 跨机条件广播、取消、定时等待、私有重排和重获锁，跨机 Word/Ready 登记及三机双归属 Word 重排与取消、超时竞争 | 真实共享后备上的跨归属 pthread 重排 |
| C5 | 取消 join、竞争 detach，160 次 join 和 160 次 detach 重建，父 Port 保持期间连续更换 160 个子拥有者 | 长期未结记录的全量审计 |
| C6 | master fork、子 worker 建线程、异步文件及共享打开对象 | 任意映射组合的完整审计 |
| C7 | [fork.c](../../tests/native/fork.c) 对持锁、禁止转移资源及未知 DSO 拒绝，安全时子进程分配、建线程、装库及写标准流，父线程继续 | 更广泛 DSO 合同 |
| C8 | 单机及跨机 sigsuspend、待决信号移交、处理器活跃时推迟停机、原号复取和掩码恢复 | 已受理的 suspend 和已选中未执行的投递仍须在原节点结算 |
| C9 | 单机及跨机 eventfd 两种模式、边沿及别名，Nginx 跨机 eventfd 回送，四片已领未确认交接与原号复用 | 任意服务关闭或失联时的完整收尾 |
| C10 | limits 夹具验证 main 返回、exit、_Exit、最后一次 pthread_exit 和 wait 状态 | 各阶段的故障中断 |
| C11 | 内存及 FD 耗尽、过大 TLS、Port 再利用、配额前置拒绝 | 所有资源在已受理各阶段耗尽和回收 |

新旧两轮的 `nginx-{V,t,T}` 的四片状态均为 0。撤销权限的负例中，wrong-port、no-files、no-listen、no-nginx-library 为 1，no-ports 为 38，no-eventfd 为 31，no-threads 和 no-nginx-threads 为 126，no-nginx-quota 和 no-nginx-eventfd 为 2。no-clock 与 no-nginx-clock 在启动时拒绝不兼容的时钟域，未进入 main。历史各目录前缀为 `br5check-`。

[头文件核对](../../tools/buildroot/sysroot.py) 从未修改的固定 musl 归档独立生成每片上游目录，合并 Glenda 公开头后逐字节对照最终 SDK。通过实际目标编译器导出类型尺寸、对齐和常用字段偏移，核对 stat、timespec、iovec、pollfd、epoll_event 与适配器布局。x86_64 的 stat 和 epoll_event 分别是 144 和 12 字节，其他三片是 128 和 16 字节。UnixError 逐项编译期断言，包含全部 131 个规范名称和数值。

N2–N4 的历史原始材料为 `br5-web`、`br5-send`、`br5-life` 与 `nginx-trace-{system,sf2}`。HTTP 覆盖完整、范围、错误和连接复用。线程试次检查任务号、执行线程、eventfd、epoll 和回调。生命周期试次独立验证 reopen、旧 worker 强制退出、替代 worker 处理 HTTP 和优雅退出。正式撤离试次禁止重启或替换 worker。

单机热身 5 次后请求 199 字节文件。下表来自 `br5-bench-{1,4}/report.json`，各列为请求每秒与 p99 微秒。每台来宾仅 1 个 vCPU。

| ISA | 单连接 100 次 | 四连接共 200 次 |
| --- | ---: | ---: |
| AArch64 | 151.65 / 11736 | 249.59 / 34445 |
| LoongArch64 | 319.36 / 3996 | 446.19 / 17637 |
| RV64 | 260.97 / 4973 | 403.05 / 15263 |
| x86_64 | 200.09 / 7308 | 307.01 / 22088 |

### N4 控制与回收

[监督日志复核](./native-supervision.json) 给出 BR6 八次独立冷启动的原始摘要及 22 个按序事件的行号，复核命令为 `python3 -B tests/native/supervision.py target/v1/evidence/suite6/life`。四片每片分别发送 QUIT 和 TERM。先由监督程序向 PID 2 发送 USR1，主进程和 PID 3 依次 reopen。未向 worker 直接投递信号。此处观察了通道两端的动作和信号投递记录，未抓取通道内逐字节消息。

PID 3 被强制终止，原始 wait 状态 9。PID 2 收到对应 SIGCHLD 并报告信号 9，随后只启动了一次替代 worker。复核器检查新旧线程池各有两条线程，旧 worker 的 199 字节 HTTP 200 和新 worker 的 74 字节 HTTP 206 均与原文件散列一致。最后确认 PID 6 按选定的优雅或立即退出路径结束，PID 2 回收它且未再拉起新进程。监督程序回收 PID 2，随后自己退出。以上操作全部与正式迁移试次隔离。

### 15e45a0 单机同版本对照

[逐组数据](./native-nginx-single15.json) 记录 32 次独立启动的构建摘要、四片 QEMU 机型、正文、配置、Nginx 和解释器散列、原始报告及串口散列。使用提交 `15e45a0044859ab7d1e135005c6a1f8d62bbf398` 的独立源码与同版 CLI 编译，两个镜像共用内核 `79e7b69c755bf216f3d0e4baede76c3bd9aefdb0bbad867f205ab1789da1b013`。直接运行与该版跨机试次相同的 Nginx 和 libc。这里无需等待完整 Buildroot 系统的启动横幅。首次预检曾因该条件等待，未计入数据。

统一使用 [batch](../../tests/cluster/bench.py) 的持久连接计时方式。热身独占一条连接，共 5 次。测量使用 1 或 4 条连接，每连接 10 次，不隐式重连。首请求总耗时包括建连，正文延迟从发出请求前到读取完整正文。每格为每秒请求数与 p99 微秒，样本量仅 10 或 40，p99 即观测最大值。每次测量按两个 ISA 并行启动，单来宾 1 vCPU、2048 MiB，宿主仍有其他构建和模拟负载。调试日志与 QEMU 模拟都会影响结果。199 字节的 index 组可与同 ISA、同发送模式和请求数的跨机 keepalive 比较。262181 字节的 blocks 组只作单机测量。

| ISA | sendfile | index c=1 | index c=4 | blocks c=1 | blocks c=4 |
| --- | --- | ---: | ---: | ---: | ---: |
| aarch64 | off | 15.54 / 76127 | 16.96 / 353204 | 4.46 / 293525 | 4.28 / 1044324 |
| aarch64 | on | 14.10 / 81011 | 15.92 / 614062 | 5.39 / 223917 | 6.25 / 773506 |
| loongarch64 | off | 20.36 / 74993 | 32.67 / 279561 | 6.61 / 171899 | 6.43 / 708727 |
| loongarch64 | on | 30.40 / 45422 | 29.61 / 283235 | 7.46 / 148645 | 9.16 / 559489 |
| riscv64 | off | 19.34 / 82872 | 30.41 / 322729 | 5.02 / 234914 | 6.24 / 879525 |
| riscv64 | on | 25.77 / 50044 | 23.46 / 300714 | 6.37 / 193219 | 9.10 / 539166 |
| x86_64 | off | 19.56 / 93608 | 24.85 / 383152 | 5.09 / 219112 | 4.90 / 898338 |
| x86_64 | on | 21.61 / 70372 | 26.12 / 330445 | 5.99 / 204045 | 8.06 / 615292 |

在上述提交的独立工作目录中构建，使用当前验证脚本所在目录 `$repo`。两套 staging 分别放在 `$root/sendfile-{off,on}`。原始客户端记录见 `target/v1/evidence/single15/direct`。每个报告均可作为 `tests/cluster/bench.py --single` 的输入。

```bash
export GLENDA_REVISION=15e45a0044859ab7d1e135005c6a1f8d62bbf398
for mode in off on; do
  ./glenda --offline --config aarch64-uefi-base image --release \
      --rootfs "$root/sendfile-$mode" --image-dir "$root/media-$mode" >"$root/build-$mode.log" 2>&1
done
for asset in index blocks; do
  for mode in off on; do
    flags=()
    if [[ $mode == on ]]; then flags+=(--sendfile); fi
    for c in 1 4; do
      python3 -B "$repo/tests/native/http_check.py" "$root/media-$mode/glenda.img" \
        --mode bench --asset "$asset" --requests 10 --concurrency "$c" --jobs 2 --timeout 120 \
        --report "$root/direct/$mode-$asset-$c" --stage "$root/sendfile-$mode" "${flags[@]}"
    done
  done
done
python3 -B "$repo/tests/native/single.py" "$root"
```

### BR6 单机附加测量

[单机摘要](./native-nginx-results.json) 保存了内核、每项系统镜像、各片串口日志与原始报告的摘要，以及附加测量逐请求的有序延迟。各用例独立冷启动，单 vCPU。先在独立连接热身 5 次，再以 1 或 4 个并发连接各顺序发 10 次 GET。每次核验状态、正文长度和内容。吞吐按客户端计时，含建立这批连接的开销，延迟从发请求前量至读完正文。p99 按向上取整排名，此处样本仅 10 或 40 次，因此等于本组最大值。宿主同时有其他构建和模拟器负载，这些观察不用于推断裸机性能。

每格为请求每秒和 p99 微秒。文件分别为 199 字节和 262181 字节。

| ISA | sendfile | 小文件 c=1 | 小文件 c=4 | 大文件 c=1 | 大文件 c=4 |
| --- | --- | ---: | ---: | ---: | ---: |
| aarch64 | off | 142.77 / 11958 | 195.43 / 57373 | 15.28 / 78325 | 21.67 / 218316 |
| aarch64 | on | 144.87 / 13699 | 203.91 / 43376 | 16.29 / 71402 | 25.80 / 214842 |
| loongarch64 | off | 264.32 / 7160 | 406.76 / 27180 | 30.01 / 36817 | 36.35 / 144295 |
| loongarch64 | on | 215.70 / 9165 | 38.01 / 18761 | 29.75 / 41247 | 37.31 / 133415 |
| riscv64 | off | 207.24 / 11455 | 273.01 / 71989 | 25.03 / 85636 | 27.37 / 187612 |
| riscv64 | on | 203.94 / 15242 | 36.34 / 21246 | 28.65 / 39730 | 35.09 / 154953 |
| x86_64 | off | 161.74 / 11514 | 272.42 / 39566 | 17.57 / 78906 | 23.75 / 203821 |
| x86_64 | on | 176.21 / 12881 | 247.29 / 34763 | 23.32 / 65137 | 24.61 / 223411 |

LoongArch64 和 RV64 在小文件、sendfile on、c=4 下分别观察到 38.01 和 36.34 RPS。两组全程耗时均超过一秒，p99 单次 HTTP 延迟却只有 18.761 和 21.246 毫秒。观测范围包含并发线程调度、连接建立和关闭等单次 HTTP 计时以外的工作，未逐项跟踪额外耗时，不据此归因于文件传输或某一服务。

## 运行资源

- Unix 视图中主进程和 worker 使用 UID、EUID、GID、EGID 1000，umask 022。标准流 0、1、2 由已授权的 Unix 会话提供，错误日志到 stderr，access_log 关闭。默认错误级别 info，调试批次切到 debug。监听授权是 `etc/glenda/listeners` 的 `0.0.0.0:8080`，缺失或端口不匹配时拒绝。进程号文件为 `/usr/local/nginx/logs/nginx.pid`。
- 单机有 128 个低号 FD，软硬上限均为 128。跨机另有 B 提供的 128 至 191，含网络连接、eventfd、epoll 和内容文件。早期部署虽然已有这 64 个位置，仍宣告上限 128。修正后的 [P17](../../services/management/nginx/limits.go) 对获权的两类进程都返回 192 和 192，拒绝修改、越权读及无效目标地址。单机声明保持原值。高号和低号资源分别有自己的可用容量。
- Nginx 读取 `/usr/local/nginx/conf/nginx.conf`，`logs` 写入本地可写层。单机站点位于 `/usr/local/nginx/html`，跨机不在镜像中安装站点内容，B 以只读方式打开卷内 `html` 子树的目录及常规文件，拒绝不合法路径、符号链接和写入打开方式。工作进程的 `worker_connections` 为 64，线程池两线程、最多排队 32 个任务。
- 两种配置均使用 Images、Threads、Signals、初始堆和可选 Unix 会话。移交版另用已登记的 Word、Ready 与 PortFactory，以及由 B 提供的共同时间域。具体能力裁减和实际拒绝位置见 [负例生成脚本](../../tests/native/negative.sh) 与 [期望表](../../tests/native/suite.py)。

## 跨机执行与证据

1. A 的 PID 2 fork 出 PID 3。TID 3 是同一 worker 的事件循环，4、5 为文件池线程。四条执行流在装入的 libc 中按 GMV1 到达已登记 0407 返回点，停放时 SQ/CQ 已排空。B 校验相同应用、计划、映像、CPU 配置和可写映射。阶段 4 同步低号 FD、控制对端、信号处置和掩码，TID 4 以第二执行代次在 B 续跑，A 恢复 3、5。master 留在 suspend 前的停点。
2. [并发观察](../../services/management/nginx/overlap.go) 在 B 接纳 TID 4 第一笔受权 F9 或 F12 后、获取文件锁前打开。此时 A 的 TID 3 必须对未结束的等待完成两笔新查询。两笔 RPC 由同一启动代次发出，编号严格递增。每次重查之间 [musl](../../runtime/native/musl/movable.h) 都返回用户态并经过 0407。响应缓存和 CHECK 帧无法推进屏障。15 秒内观测不足即失败。B 在屏障释放后才提交文件前缀并完成上游同号任务，A 的 epoll 分派 eventfd 并执行相应 handler。只比较各来宾自身日志顺序和有因果关系的操作，禁止相减两台来宾时钟。该试验刻意延长了第一笔请求，不能用作未插桩性能结果。
3. 第一连接读完 4096 字节后暂停读取。第二连接同时请求区间 [501,66038)，获得 206、65537 字节。第一连接初始提交信用为 65536，正文仍在途。排空 A，阶段 5 交接控制状态，依次迁移 5、3、2。B 对原等待逐笔检查登记、70 保留与 71 换路，沿用原 Op。先关旧卷句柄，由 C 拒绝 A 旧代 flush，B 在卷 42、挂载 8 上复核文件身份和大小，再接管打开对象。
4. 监督端在 A 清点完成后停止 A 及其隔离适配器，核实两进程已退出。B 查验对端断线和 ext4 接管后释放原 socket 信用。关闭客户端重试。第一连接接续完整 200、262181 字节，再取 200、199 字节。第三条新连接取 [65529,262181)，得到 206、196652 字节。客户端逐字节校验并保存正文摘要。三次握手、四次响应共 524569 字节。F9、F12 各有 20 笔正前缀。F12 保留未发送尾部，零进度 EAGAIN 单列，信用限制与真实 TCP 窗口分别记录。F12 在提供者内部按段读文件再交给流服务，存在内存复制。
5. 首轮 `web9ev-{aarch64,riscv64}`、`web10ev-tls-{loongarch64,x86_64}`、`web10ev-rc-*`、`web10sf-{tls,rc}-*` 共 16 份可复核原连接、恢复、文件偏移和任务往返。缺少受控的重叠观测，故这批只作历史诊断。新版 `web11ev-tls-x86_64` 的 B 日志 104、105 行，在首笔文件任务受理之后和实际完成之前分别记录 A 启动 6 对同一 serial 18 的两笔查询，RPC 18014398509482081 和 18014398509482083。`web11sf-rc-aarch64` 对应 B 日志 125、126 行、A 启动 7、serial 20、RPC 18014398509482107 和 18014398509482109。两例均在上游任务 0 内。

### 有并发屏障的诊断批次

`web11{ev,sf}-{tls,rc}-*` 的四架构、两种传输、两种文件路径共 16 种组合经 `--matrix` 复核，16 个应用后备身份均不同。每个 F9 样本记录 20 个完整任务，每个 F12 样本记录 21 个终结任务，含一次零进度 EAGAIN。下列数字为 Word / Ready 等待登记次数。该批次的等待端口工厂请求尚为早期短格式，不能用作冻结 28 字节格式的正式互操作证明。

| ISA | F9 TLS | F9 RC | F12 TLS | F12 RC |
| --- | ---: | ---: | ---: | ---: |
| AArch64 | 74 / 30 | 74 / 28 | 74 / 39 | 78 / 39 |
| LoongArch64 | 70 / 31 | 66 / 30 | 68 / 38 | 71 / 39 |
| RV64 | 68 / 29 | 81 / 29 | 70 / 38 | 71 / 37 |
| x86_64 | 73 / 29 | 74 / 28 | 74 / 38 | 66 / 39 |

### 独立 libc 试次

四个独立三节点试次 `full-libc-{x86_64,aarch64,riscv64,loongarch64}` 均已通过。[结果](./native-libc-results.json) 保存构建、控制阶段摘要、应用与等待身份、各机日志散列和对应行号。执行 `python3 -B tests/cluster/libc_move.py --matrix "$work"/full-libc-{x86_64,aarch64,riscv64,loongarch64}` 时请只传四个报告目录。该组构建的内核与单机批次有差异，不能将两批描述成同一镜像。

[原生夹具](../../tests/native/libc-move.c) 以 `--web-libc` 单独安装，命令见 [工具说明](../../tools/native/README.md)。进程、线程和后备沿用相同机制，业务使用两条普通 TCP 连接同步，结果不计入 Nginx 请求。A 上的 TID 3 在工厂未发布时尝试早期 W6，只有明确收到 Unsupported 且尚未提交实际等待才继续同步 W6。进入共享状态后下一次重新申请 PortFactory.1，使用 28 字节请求及独立 Op。已接纳或结果不明时禁止改道重做。B 接管后新私有匿名页使用逻辑区间之外的本地等待键，旧映射和已登记操作的键保持不变。新线程实测至 TID 6，分布式等待适配仍限定本试验的 64 个逻辑号，未验证循环复用到更大的逻辑号。

[深栈试次](./native-libc-stack.json) 在同样的四个 ISA 上增加了 25 层栈。TID 3 在迁移前保存 TID 4 的栈地址与 TLS 指针。TID 4 在 B 续跑并核对向下舍入后，A 上的 TID 3 仍使用默认舍入并通过这两个指针更新 B 所用的数据。两端对同一变量各做 1024 次原子递增。TID 4 检查总数、指针、内容和每一层栈的两端标志。本组未直接固定活跃向量寄存器的值。

首次 `deep-loongarch64` 虽然完成程序，但 TID 3 在提交前停放，序号 20 在 B 首次登记，缺少原等待交接证据。该次不计入通过。相同版本 `deep-repeat-loongarch64` 与其他三片均核对到 TID 3 和 5 各自的 70、71 记录。可用 `python3 -B tests/cluster/libc_move.py --matrix --stack target/v1/evidence/deep-{x86_64,aarch64,riscv64,repeat-loongarch64}` 复核。后续版本在 libc 专项中要求 B 先观测到源端未完成的两个登记，并核实 epoll 正在监听受限连接的可写事件，再请求排空。观察超时则拒绝切换。常规 Nginx 的排空条件不变。

[TSD 试次](./native-libc-tsd.json) 单独核验了四片。执行 `python3 -B tests/cluster/libc_move.py --matrix --tsd target/v1/evidence/tsd2-{x86_64,aarch64,riscv64,loongarch64}` 可由原始日志复核。早期 LoongArch64 试次中 TID 6 查询限制时，TID 3 已提前放锁，未观察到新的排队等待。调整夹具的同步顺序后重跑四片，保留对真实排队和旧等待交接的要求。

- C2 由 TID 4 绑定指向自己 TLS 的线程专有数据，在迁移前后核对地址和内容，且停放期间没有发生清理或析构。取消以后，清理处理器执行一次。第一次析构检查键已清空并重新设置，第二次终止迭代。join 后核对析构总数为二。新线程检查键初值为空。主从进程、原池线程和新线程观察到的 NOFILE 软硬限制均为 192。
- C3 由 TID 4 在 A 持有 ERRORCHECK 锁，迁往 B 后重入返回 EDEADLK。TID 3 仍在 A，异主解锁得到 EPERM。TID 4 在 B 成功解锁，随后 TID 3 可取得锁。
- C4 让 TID 5 在 A 等待条件，TID 4 在 B 等待同一个条件。A 离线后取消 TID 4 并发出通知。TID 5 沿原登记取得通知，TID 4 的清理回调必须重获 ERRORCHECK 互斥量才能解锁。join 核对 PTHREAD_CANCELED 和清理一次。
- C8 在 master 屏蔽 SIGUSR1 时进入 suspend 前停点。移交后接收 worker 的信号，处理器内再向自身发送，连续两次 suspend 核对 EINTR、交付次数和原掩码。没有在处理器活跃时强行迁移。
- C9 为普通及信号量 eventfd 各创建别名，原对象写 1 后消费 EPOLLET 通知，验证立即再取无事件。在 A 从别名再写 1，B 接手后要看到第二次边沿。普通对象读 2，信号量读两次 1，随后均返回 EAGAIN。已取未交付的异常切点见下方 W6 试次。
- 同一打开对象的两个描述符在 A 读 13、11 字节，A 离线后在 B 续读 13 字节，核对偏移 0、13、24 和全部 37 字节。B 申请新私有页、检查初值、创建新线程访问该页并登记 Word 等待。C11 实际耗尽 eventfd 配额，得到 EMFILE，释放一个名额后重新取得相同编号。

### 原生 TCP、Port 与管道

这里的四片和三机试次均为 QEMU 全系统仿真，未使用物理板卡。

[Port 四片结果](./native-libc-port.json)记录了两条普通 TCP 连接。A 对第一条连接用 MSG_PEEK 看到 3 字节，随后 MSG_WAITALL 实际读取 3 字节。第二次读因 EAGAIN 进入 W6。交接前后由 B 核验同一 TCP 对象、等待号和路由代次。客户端确认 A 与对应 RNIC 进程都退出，才补发 6 字节。B 继续请求余下 6 字节，应用核对全部 9 字节。随后以容量 1 的 Port 连做两轮重复登记、满额拒绝、重复取消和原批复取，并验证迟到的首轮 ACK 不改变第二轮结果。后者用测试专用 libc 副本调用正式接口。

[管道四片结果](./native-libc-pipe.json)沿用上述检查。W1 在 B 的高号描述符域创建非阻塞管道，核验工作进程、描述符权限和端点方向。A 先复制两端并关闭原号，以 W2 核验可写，再写 100 和 4096 字节。第二笔 4096 字节原子写必须得到 EAGAIN，5000 字节写只接纳 3996 字节。A 退出后 B 从同一队列读出 100 和 8092 字节，逐字节核验原内容，追加 5 字节并验证最后一个写端关闭后的 EOF。此项只覆盖 B 既有队列，低号本地管道不做跨机导入。

按[工具说明](../../tools/native/README.md)重建，保留原始日志时可复核两组四片结果。

```sh
python3 -B tests/cluster/libc_move.py --matrix --port target/v1/evidence/port1-{x86_64,aarch64,riscv64,loongarch64}
python3 -B tests/cluster/libc_move.py --matrix --pipe target/v1/evidence/pipe1-{x86_64,aarch64,riscv64,loongarch64}
```

### W6 已领未确认和联合映射

[四片复核](./native-libc-claim.json)在 W6 取得包含两项 EPOLLET 与 EPOLLONESHOT 事件的 Port 批次后停放。此时服务已经保存结果，用户数组仍是哨兵，尚未发 ACK。停点由[夹具的 libc 副本](../../tests/native/claim.h)插入。B 核对同一等待号、批次和 Take 号经 70、71 从代次 1 切至 2，重取内容逐字节相同。应用收到两个不同的 64 位用户值。未重新启用时没有下一项，显式重新启用其中一个后只收到更新后的用户值一次。Port、epoll 和事件源始终位于 B，验证的是消费线程及其责任交接。

同次运行在 A 申请三个相邻的 4 KiB 匿名页。B 读写首尾后才由 A 释放中页，A 再申请一个新页并核验初值和相邻页。两端日志记录相同的五次联合提交，代次 2 到 6，移除多出一次排空记录。A 离线后再次读取三页。[复核脚本](../../tests/cluster/libc_move.py)同时调用两端映射日志检查。分配器使用递增 VA，此处未验证在原 VA 上重用另一对象。

```sh
python3 -B tests/cluster/libc_move.py --matrix --maps target/v1/evidence/claim2-{x86_64,aarch64,riscv64,loongarch64}
```

### 原号复用与 stdio 预读

[四片 QEMU 复核](./native-libc-reuse.json)在原描述符上登记事件后，保留别名并关闭原号，再用新 eventfd 取得相同编号。A 上的 MOD 不能命中旧对象，另一次 ADD 成功，同一别名在 poll 向量中出现两次，各自得到 POLLIN。B 在旧别名、新对象与显式重设后依次获得三个不同的 64 位用户值。信号量模式 eventfd 第一笔读后计数仍为正，此时没有新的可读边沿。

同一夹具调用 musl 的 fread。FILE 持有 100 字节的预读区，另有 8 字节供回退使用。第一次请求 1 字节，上游 `__stdio_read` 通过 F1 在管道中实际消耗 100 字节。测试专用 [stdio 插桩](../../tests/native/stdio-cut.h)在 F1 返回、文件游标与用户缓冲区尚未更新时检查哨兵并停放。B 恢复后继续执行原 libc 代码，先交付 1 字节，再用 fread 取得 99 字节。后续另外读出 8092 字节和 5 字节，逐字节核对。F1 在停点前已经结清，跨机未确认的是同时持有的 W6 批次。此处验证了 libc 的预读缓冲区、栈和用户指针，没有验证任意在途 F1 都能迁移。

```sh
python3 -B tests/cluster/libc_move.py --matrix --reuse target/v1/evidence/reuse1-{x86_64,aarch64,riscv64,loongarch64}
```

### W2、W3 和可移动的就绪等待

[零超时四片结果](./native-libc-select.json)和[非零超时四片结果](./native-libc-levels.json)来自三台 QEMU 全系统仿真。A 在原生进程中发起两次 Ready.1 和两次 Ready.2。B 在 A 和 A 的 RNIC 进程退出后对复用的编号再发起各一次。检查项包括 poll 中重复条目各自计数、select 三个位集、超时清空、无效描述符返回 EBADF 时保留原位集。每次复核都按线程和 epoch 检查 B 的登记序号严格递增。这两个试次在移交时保留的是先前的 W6 批次，未在迁移中挂起 Ready.1 或 Ready.2。

```sh
python3 -B tests/cluster/libc_move.py --matrix --select target/v1/evidence/select1-{x86_64,aarch64,riscv64,loongarch64}
python3 -B tests/cluster/libc_move.py --matrix --levels target/v1/evidence/levels1-{x86_64,aarch64,riscv64,loongarch64}
```

原生 musl 只在当前线程已取得迁移授权且等待会话已发布时才为非零超时的高号等待使用 Ready.1 或 Ready.2。低号观察值由调用方沿原授权取得，在同一份请求中携带 FD、掩码、就绪位和逻辑打开编号。B 按原号和打开身份核验，保留重复项的独立位置。单独的本地等待继续走 W2 或 W3。带临时信号掩码的混合等待见下文 C8 试次。任意低号管道导入仍未覆盖。

树内 GNC1 版本 2 在 16 KiB 快照中增加逻辑打开号高水位和描述符对应的打开身份。别名沿用相同编号，编号最大为 0x7fffffff，耗尽后拒绝分配。接收方拒绝旧快照和代次倒退。两端内核、三个 Unix 模块及 Go 来宾需要一起更新，公开 Native ABI 和 Wait IDL 保持不变。

[混合等待四片结果](./native-libc-mixed.json)把标准输出、控制通道和高号 eventfd 放入同一次 poll 与 pselect。A 和 B 分别检查三个就绪项，再等待两毫秒验证空通道与空 eventfd 超时。低号观察在两端沿用同一逻辑打开号。独立 Go 测试通过替换低号对象，验证原 poll 中两个重复项都返回 POLLNVAL，高号条目没有误报。

```sh
python3 -B tests/cluster/libc_move.py --matrix --mixed target/v1/evidence/mixed1-{x86_64,aarch64,riscv64,loongarch64}
go test -race ./services/management/nginx -run Mixed
```

[未就绪混合 poll 的四片 QEMU 试次](./native-libc-mixed-pending.json)使用单独的测试版 recvfrom，在 MSG_WAITALL 已取得前三字节后同时等待 C 的 TCP 和空控制通道。B 按原编号接管 TID 3 的 Ready.1，方法 70 持有第 1 代等待，方法 71 转入第 2 代。A 与其 RNIC 进程退出、B 确认断连后，客户端才发后六字节。原 poll 只报告 TCP 可读，原 recv 返回九字节且没有重读前缀。这里的等待组合由测试专用代码选择，正式库仍走原接收路径。该试次与 W6 已领取批次、FILE 预读试次分开。

```sh
python3 -B tests/cluster/libc_move.py --matrix --mixed-pending target/v1/evidence/pending1-{x86_64,aarch64,riscv64,loongarch64}
```

### 数据报与 TCP 半关闭

[四架构 QEMU 复核](./native-libc-messages.json)保留前述混合 poll 的交接点。另在 B 的文件描述符服务上创建一对非阻塞 AF_UNIX SOCK_DGRAM 套接字。A 复制接收端并关闭原编号，发送零长度和 6 字节消息，窥视第一个报文。B 在同一接收对象上先消费零长度报文，随后用 3 字节缓冲区两次指定 MSG_TRUNC，第一次同时指定 MSG_PEEK。两次返回 6，实际均只复制 3 字节，下一字节保持哨兵，最后 poll 无事件且 recv 返回 EAGAIN。此处是匿名数据报对，未验证有地址的 UDP 或 Linux Persona。

客户端先发 3 字节，A 停机前已在 C 的原 TCP 连接上 PEEK 并消费此前缀。在 A 和 RNIC 退出后再发送 6 字节并半关闭写方向。B 上原 WAITALL(12) 读到后六字节，继续索取的 3 字节遇到 EOF，原调用短返回 9，未写入的三个字节保持初值。随后 recv(12) 仍返回 EOF，应用还能从同一连接反向发送末字节。首轮检查暴露了缺失的 Socket.2 方法授权，第二轮修正了测试本身对 9 字节有效内容的比较长度，汇总只使用修正后完整重跑的四组。

```sh
python3 -B tests/cluster/libc_move.py --matrix --messages target/v1/evidence/messages3-{x86_64,aarch64,riscv64,loongarch64}
```

### 管道读取结果移交

[四架构 QEMU 复核](./native-libc-pipe-claim.json)均观察到操作 20、批次 4、Take 21 和下一次读 EOF 的操作 22。

```sh
python3 -B tests/cluster/libc_move.py --matrix --pipe-claim target/v1/evidence/pipeclaim1-{x86_64,aarch64,riscv64,loongarch64}
```

在启用可迁移等待的进程内，GNA1 的 `wait.pipe` 句柄 49 仅授予 Pipe.read。服务核验进程、线程、已发布的 Port 会话、描述符的读端资格与非阻塞属性。原操作已接纳时按原号查询，不会拿同一编号的新对象重新读取。仅在 Port 工厂或 Pipe.read 明确返回未接纳的 Unsupported 后回退原同步调用。权限拒绝、响应丢失和已接纳状态均不得触发同步重读。

本组从高号非阻塞管道写入 100 字节并关闭写端，再由 musl 调用 readv。三个向量长度为 64、128、64。应用地址只保留在用户栈上，服务仅取得 392 字节的独立区，其中头部 96 字节、向量描述 40 字节、结果上限 256 字节。服务消费 100 字节并排空写回后，沿原 Port 的 Take、Save、Dispatch 流程交付结果区。测试专用的 [pipe-claim.h](../../tests/native/pipe-claim.h) 在 libc 尚未分散复制时暂停，校验三个目的缓冲区仍填满 0xa5。

在 70、71 交接后，B 复用原 Take 号核对同一批的 64 字节事件、完整有效结果及原哨兵。生产代码 `pipe_deliver` 向三个向量各复制 64、36、0 字节，随后 Ack。再次 readv 必须得到 EOF，且所有未写入字节均保留原值。此试次独立于 W6 已领取试次。当前仅验证高号非阻塞普通 readv 的单页路径，最多 64 个向量，未覆盖专用大结果区、阻塞管道或已向用户写回部分字节时的中断。

## 故障与否决

### C4 跨归属 Word 双键与等待路由

[三机矩阵](./native-word-pairs.json)沿用 `pairs` 工作负载，在独立检出的 `970231a95a7e213259766d71aad1dfb92f1b1076` 上重建带本节竞争用例的四片来宾节点。报告保留四片节点和启动器的实际摘要，未把测试改动冒充基线提交。四个 ISA 各跑两种配置，控制链路均双向认证。配置 0 走 TLS/TCP，配置 1 在批准的隔离环境中用合成数据走明文 Soft-RoCE RC。

每组的 X 归节点 1，Y 分别归 2 和 3。两个提交用例按 X、Y 和 Y、X 的顺序预留。第三例回滚，原 X 队列的五项仍可唤醒，Y 不可唤醒。每组在 72 和 73 各制造三次未知结果，先查再按原号重试，完成 18 次领取与排空。每次提交在两侧保留预留状态时对三个待迁移的等待者实施以下检查。

- 用 70 保持原路由。没有决定证明的 71 必须失败。每个等待者在两侧都接受取消与过期竞争，每侧六次，全部等待最终决定，不能提前投递。
- 使用可重复的逻辑时间，从 10 开始，剩余期限 5。第一个等待在 14 先取消，第二个在 15 先过期，第三个先由 Y 唤醒。校验取消结果、ETIMEDOUT 和正常返回各一个，并检查转移没有重置期限。
- 重放 70、71，拒绝旧路由，在新一代路由重复派发只调用一次。接收方按原操作号核对胜者，发送方检查领取的结果和排空次数。

这组证据来自受权的 Word 服务、双键移动协议及实际三机通信。时钟由用例推进，线程路由用测试对象驱动。此处没有使用跨节点共享文件映射，也没有把私有 pthread 键分配给远端。

对八个原始目录运行 `python3 -B tests/native/c4_replay.py --matrix <目录…>`。脚本先完整复核控制面和原有三例，再对每次试次分别篡改 10 处证据，包含去掉全部竞争日志，要求全部拒绝。历史格式仍可用旧入口回放。

### C4 私有条件变量与真实定时等待

[八次三机试验](./native-libc-conditions.json)使用 `970231a95a7e213259766d71aad1dfb92f1b1076` 的四片内核、可迁移 SDK 与上一节的四片节点，并加入测试版 musl、应用和回放检查。四架构各运行一次 TLS/TCP 和一次管理员批准的隔离明文 Soft-RoCE RC，控制会话均双向 TLS。各组核对相同的内核、libc 和应用摘要。构建、撤离与回放方法见[工作台说明](../../tools/native/README.md)。

TID 4 在 B 等待，TID 5 在 A 登记，两个线程共享同一私有条件变量。沿原号 70、71 切换 TID 5 的分派位置，撤空 A 和其代理后，B 新建的 TID 7 加入条件等待，TID 6 用 `pthread_cond_timedwait` 设置 250 ms 的时限。主调线程持有互斥量，发出取消并保持锁，直到 TID 4 已选取消、TID 6 已选超时且两者都进入重新加锁路径。此时广播给剩余两个等待者，在调用方释放互斥量前，这四项均不得返回或运行取消清理。

测试版 libc 在 musl 的 relock 标签记录返回类别，在结果交付前核对私有 `FUTEX_REQUEUE` 成功移动一项且没有重发。TID 5 取得锁并重排 TID 7 的等待，双方重获锁并解锁。TID 6 确认 ETIMEDOUT，TID 4 由持锁的清理回调解锁，join 确认 PTHREAD_CANCELED 且析构两轮。释放后的四条完成记录允许调度产生不同顺序。两把私有等待键都留在 B，没有分配给 C。

[反例回放](./native-libc-conditions-checks.json)逐次改动 17 处证据，包含改换四个等待者各自的归属、提前重获锁、重排或投递两次、修改路由代次、丢失超时与取消。每次都须拒绝。

### 定时取件、原业务等待和远端批次复取

[八组三机实测](./native-libc-take.json)使用 `970231a95a7e213259766d71aad1dfb92f1b1076` 的独立构建目录，加入 `745d453` 的有界 Take 服务、时钟桥、应用、回放支持及后续本机 Port 观察许可检查。相关 Go 和 C 源逐项比对，未使用开发中的跨归属共享字。每个架构分别验证 TLS/TCP 和批准的隔离明文 RC，两种配置均保留双向认证的控制会话。原先只测 B 的 x86_64 单次试跑缺 A 的重新授权，不计入这八组。

运行方法见[工作台说明](../../tools/native/README.md)。正式应用在 A 和 B 分别向空 eventfd 对应的 Ready.3 登记一项。取件期限使用调用节点自身的 0407 绝对单调纳秒。首个期限设在 2 ms 后。Port 返回 Timeout，调用者复读本机时钟并按原业务号查询，要求仍在等待。超时只结束取件，不得取消登记，后续即使可读也不能用已超时的取件号领取。

A 在第二次取件前写入 eventfd，B 作为权威持有已领取的批次。A 相同请求号重试，B 重新检查当前路由、未确认批号、原业务号和原期限，重新授权 64 字节输出。原先的 Portal 输出令牌只读取一次。A 退出后，另一项登记由 B 的 TID 3 发起。新建的 TID 6 等待测试通知并延迟 20 ms，TID 3 的第二次取件必须已观察到空队列才可计入通过。原登记在 eventfd 唤醒后只交付一次。两侧分别检查相同取件号的两次结果逐字节相同，改动期限必须 Conflict，重复 Ack 后原业务仍为已确认。

[反例检查](./native-libc-take-checks.json)逐组破坏 14 处证据，包括丢掉重新授权、丢掉等待记录、错误批次或原号、取消期限冲突。Go 的 `TestTakeDeadline` 另外覆盖在期限检查时同时可读、无时钟、读取失败、负数、倒退和无限等待。精确同一时刻的竞争使用受控时钟，三机试次验证真实超时与其后的唤醒。当前窗口限于独立的一项领取，前批另行确认。

### C8 混合等待的临时信号掩码

[八组三机实测](./native-libc-masks.json)沿用上一节的四片内核及来宾。每种架构分别通过 TLS/TCP 和管理员批准的隔离明文 Soft-RoCE RC，控制双向 TLS。独立应用使用带观测点的测试版 musl，测试脚本和运行方法见[工作台说明](../../tools/native/README.md)。

TID 3 在 A、B 分别测试含有低号控制通道和高号 eventfd 的等待。原掩码阻塞 SIGUSR2，临时掩码阻塞 SIGURG。先向自己发送 SIGUSR2，确认在安装临时掩码时交付，处理器同时观察到 SIGURG 和正在处理的 SIGUSR2，`ppoll` 返回 EINTR。随后在 `pselect` 的登记已被接收时通过测试钩子调用 `pthread_kill`，要求原号撤销并返回 EINTR。两次中断、一次超时和一次可读返回后分别读取并核对原掩码。

musl 在变更掩码前读取本线程的处理器调用序号，在安装后和等待期间重新比较。登记已经发出时，通过原操作的取消与完成结果决定返回值。A 与 B 之间还保留一次带临时掩码、含控制通道和流套接字的混合等待。测试钩子在 A 登记后和 B 领取前调用 `rt_sigprocmask`，两次均须读到只阻塞 SIGURG。恢复后检查旧掩码和两处观测标记。七次登记使用同一个低号描述符及逻辑打开编号，其中五次正常完成，两次登记后中断。安装时即已交付的两次信号不产生登记。

[反例回放](./native-libc-masks-checks.json)逐组改动 13 处证据，覆盖两端缺失信号、中断和恢复记录，发送者不符，交接掩码、路由、等待号或描述符错误，以及撤销后重复投递。此试次只覆盖可导入的低号通道与现有高号等待对象。

### 同时保留 PEEK、WAITALL 和大写入的未交付结果

在 GitHub 独立检出的 `970231a95a7e213259766d71aad1dfb92f1b1076` 上加入本节测试和管道写入日志，重新构建四片 SDK、来宾节点与应用。运行命令见[独立 libc 试次](../../tools/native/README.md)。开发阶段旧内核不支持新版同址替换测试，此试次随后与映射试次分开运行。RV64 的一次额外 Nginx 镜像预热和节点编译共用中间文件导致预热失败，单独重建后内核摘要与正式试次相同。未将预热和旧内核运行计入下列结果。

[八次三机实测](./native-libc-prefix.json)覆盖 x86_64、AArch64、RV64 和 LoongArch64 两种传输配置，三节点控制均走双向 TLS。配置 0 使用 TLS/TCP，RC 计数保持为零。配置 1 仅在隔离合成数据环境中启用明文 Soft-RoCE RC，退出 A 前检查全部双向队列对和向量。队列计数包括传输层启动向量，不能由此推断管道数据经 RDMA READ 或 WRITE 零拷贝交付。八次使用相同的内核 FatELF、四片应用和插桩 libc。各次启动身份、授权、端口与连接独立生成。

同一调用栈上嵌套三项真实操作。原连接在 C，先由 A 选择 PEEK 的 `abc` 快照，应用缓冲区仍为空。WAITALL 随后在同一连接消费 3 字节。等待余下 6 字节时，A 在管道中写入 4196 字节，4096 字节原子写因只剩 3996 字节而返回 EAGAIN。5000 字节写被接纳 3996 字节，测试版 libc 留住返回值，用另一条管道上已领取未交付的 readv 触发停放。原号和批次经 70、71 交接后，在 B 重取 100 字节并按 64、36、0 分散交付。

A 和其适配器退出后，宿主向原 TCP 连接提供 `defghi`。B 由可读通知继续，核对管道内的 8192 字节与输入前缀相同、再读 EAGAIN，只补写 1004 字节并检查 EOF。WAITALL 在原 TCP 对象上只请求剩余 6 字节，最后将最初的 PEEK 快照交付应用。服务审计要求四笔来自 A 的写入 RPC 号各异，B 的后缀是本地调用。该切点覆盖服务已应答的未交付结果。它没有丢弃 5000 字节写的服务答复，也没有重新发起原写请求。

[反例复核](./native-libc-prefix-checks.json)对每次试次在内存中单独破坏 13 处证据，含原子写部分提交、重复接纳、后缀过早、PEEK 提前交付、错用传输配置、RC 计数和 A 适配器未停，全部拒绝。脚本见 [prefix_replay.py](../../tests/native/prefix_replay.py)。

### C8 与 C11 的信号和控制回执

[四架构单机 QEMU 仿真](./native-control.json)各完成 585 个请求，退出码均为 0。测试在独立 SDK 副本中插入 [control.h](../../tests/native/control.h) 的两个观察点。常规 libc 不携带这些插桩。此轮使用可迁移 musl SDK 和独立测试入口，未重建完整 Buildroot 系统。

- 首个 pthread_join 已经领取结果但未 Ack。原 join 与 Take 各钉住一条回执。测试通过 B2 执行 255 次 Images.begin 和 Images.abort，填满其余 510 条。再 begin 得到业务错误 5。使用原 Take 复取的 64 字节事件与原值逐字节一致，96 字节结果区无变化。原 Ack 完成后，被拒操作原号重试得到有效装载号，再取同号仍是该装载号。撤销该装载后第二次创建和 join 成功，线程槽由逻辑号 2 更新为 66。此项验证控制回执耗尽和既有领取的收尾，不涵盖所有内存、TLS 或控制操作的耗尽次序。
- 程序在屏蔽 SIGUSR1 时发送该信号，首次处理器内再次发送。每次 Signals.take 的第一份答复只供比较，同号复核完整 32 字节后才进入处理器。四片均依次看到 serial 1、2，两次 sigsuspend 均返回 EINTR 并恢复原掩码。Go 服务测试 `TestSignalSuspendCuts` 另覆盖换掩码之后的到达、待决集合导出及 suspend 已受理、投递已选择或处理器活跃时的移交拒绝。错误 serial 与重复 finish 均被拒绝。

```sh
tests/native/cuts.sh "$work/br/output/glenda" "$work/control" --pressure
"$glenda" --config aarch64-uefi-base --offline image --release --rootfs "$work/control" --image-dir "$work/control-media"
python3 -B tests/native/system.py "$work/control-media/glenda.img" --report "$work/control-run" --expect 'GLENDA:CONTROL join reused' --expect 'GLENDA:SIGNAL handlers=2 masks=2'
python3 -B tests/native/control.py "$work/control-run"
go test -race ./services/unix/unix-process/guest
```

### C8 跨机信号交接

[unix-process](../../services/unix/unix-process/guest/control.go) 在 16384 字节的私有 GNC1 记录中保存已分配的最大投递序号、两个进程与四个逻辑线程的待决集合。进程信号带原发送者 PID、UID、code 和 status。阶段 4 只向 B 交付 TID 4 的待决集合。master 留在 A，worker 有未处理的进程信号时推迟拆分。分开运行期间，A 使用高于原序号的偶数，B 使用奇数。阶段 5 向 B 交付其余线程和两个进程的待决事实，保留 B 已运行的 TID 4，随后从双方最大序号之后继续投递。目标拒绝重复安装、序号回退或覆盖本地待决事实。序号耗尽时保留待决位。两端在拆分期间分别产生投递的情况由 `TestDeliveryHandover` 检查。

[四架构三机试次](./native-libc-signals.json)分别在 x86_64、AArch64、RV64 和 LoongArch64 上以控制面 profile 0 完成。四组复用已有可迁移 SDK 和控制程序，重新构建 unix-process 与插桩后的 musl，运行 [libc-move.c](../../tests/native/libc-move.c)。每次进入处理器前，夹具使用原 Op 再取一遍 Signals.take，比较完整 32 字节。复核器将每个 serial 与内核日志中的信号及发送者逐一关联，并核对 A、B 各自的停点和交接顺序。

| serial | 节点 | 信号 | 发送者 PID | 观察 |
| --- | --- | --- | --- | --- |
| 1 | A | SIGUSR2 | 2 | 在处理器内执行 0407 停点，原代次继续运行。处理器返回后才允许停止 master |
| 2 | B | SIGUSR2 | 2 | A 在屏蔽期间登记，B 第一次 sigsuspend 暂时解除该信号的屏蔽，保持 SIGURG 屏蔽 |
| 3 | B | SIGURG | 3 | TID 4 已在 B 上运行后，A 的 worker 向已经停下的 master 发送。B 第二次 sigsuspend 命中 |
| 4 | B | SIGUSR1 | 3 | A 退出后由 B 的 worker 发送 |
| 5 | B | SIGUSR1 | 2 | 上一次 SIGUSR1 处理器内再次发送，留至下一次 sigsuspend 处理 |

四次 sigsuspend 均检查 EINTR，夹具还检查处理次数和原掩码。迁移停点在 suspend 受理前，已选择未执行的投递仍需在原机完成。此试次没有迁移正在使用的信号栈，也未验证两端任意信号的并发路由。构建和复核使用[工具说明](../../tools/native/README.md)中的 `--signals`。

### 单机管道与流

[IO 夹具](../../tests/native/io.c) 的[独立四片结果](./native-io.json) 各有 78 个请求。每个试次先验证 UNIX 数据报的零长消息、窥读和截断，核对截断时报告 6 字节但只写入缓冲区前 3 字节。首轮空消息发送曾错误地用文件追加标志表示套接字写，服务拒绝并返回 EINVAL。修正为现有套接字发送方法后重跑四片。

PID 2 把管道读端经 SCM_RIGHTS 发给 PID 1，写入的 100 字节和管道对象由描述符及排队中的权利持有。流测试用 FIONREAD 确认父进程确实已消费 3 字节，再发送后续 5 字节。父进程先窥读，再以 WAITALL 取得 3+3，第二次 WAITALL 在 EOF 得到合法的短结果 2。父进程按原始状态 6912 回收 PID 2，并复核再次 waitpid 返回 ECHILD。此后才取走排队的描述符，确认 CLOEXEC、POLLIN、管道的 100 字节原序和 EOF，关闭后原号报 POLLNVAL。该组没有跨机迁移管道对象。

[新增 W3 的单机四片复核](./native-io-select.json)每片 81 次请求。增加零超时 select、pselect 的三个集合与 EBADF 保持输入集合检查。单机原始日志可运行 `python3 -B tests/native/io_report.py target/v1/evidence/select-1-run` 复核。

[第二组 W3 单机试次](./native-io-signal.json)在 QEMU 四种 ISA 分别启动，AArch64、RV64、LoongArch64 各 98 次请求，x86_64 为 100 次。先屏蔽并发送 SIGUSR1，将空管道读端放入 pselect，临时切换到原掩码，信号处理器执行一次。返回 EINTR 后核对原位集、屏蔽状态和用户 timespec 不变。下一次 select 以 100 ms 超时返回 0，在 nfds=64 边界保留未授权写回的第 65 位。写入一字节后，再次执行 pselect 得到可读并复核掩码。首轮测试误把 write 的期望返回值写成 0，改为 1 后重新构建。运行 `python3 -B tests/native/io_report.py --signal target/v1/evidence/select-3-run` 可核验信号和正常退出顺序。

[原号复用的 QEMU 四片复核](./native-io-reuse.json)在上述信号检查后启动两个线程，分别等待 select 和 poll。每次主线程用一次 dup2 把空 eventfd 的编号替换成值为 7 的新对象。旧 select 返回 EBADF，原位集不变；旧 poll 返回 POLLNVAL。新对象的 7 均由主线程读回，两个等待线程都正常退出。运行 `python3 -B tests/native/io_report.py --reuse target/v1/evidence/select-4-run` 复核。

```sh
tools/native/make-root.sh "$sdk" "$root" io
./glenda --offline --config riscv64-uefi-base image --release --rootfs "$root" --image-dir "$media"
python3 -B tests/native/system.py "$media/glenda.img" --report "$report" --timeout 65 --status 0 \
  --expect 'IO datagram zero peek trunc' --expect 'IO stream waitall 3+3 eof=2 sender reaped' \
  --expect 'IO select pselect eof invalid' --expect 'IO pipe rights 100 eof=0 poll invalid' \
  --expect 'IO select timeout boundary64 EINTR restored' --expect 'IO poll select dup2 stale generation'
```

### Nginx 动态模块与装载路径

[四片实测](./native-nginx-modules.json) 使用同一个 Nginx 主程序和同一四片内核。模块来自 [version.c](../../tests/native/version.c)，只注册一个返回成功的初始化回调。首次直接指定 `/lib/ngx_version_probe.so` 时，原装载器只接收裸名，四片均得到 ENOENT。此后装载器在查找已装入对象之前，将 `/lib/` 下单层文件名转换成原有 Images 授权使用的名字。不新增文件系统读权限。该改动单独构建和验证，未回填先前的 BR6 镜像与 15e45a0 基准。

| 场景 | 检查点 | 四片结果 |
| --- | --- | --- |
| matching | `nginx -t` 加载版本 1030009 | 配置测试成功，退出 0 |
| previous | 同一配置，模块版本改为 1030008 | 诊断包含两个版本号，退出 1 |
| outside | 仍装配同一正确版本模块，只请求 `/tmp/ngx_version_probe.so` | 装载失败，退出 1 |
| tls | TLS 夹具在裸名装入后按绝对路径作 NOLOAD 查询 | 同一对象，五类越界或非规范路径的普通加载与 NOLOAD 均失败，退出 0 |

使用带上述装载器的四架构 SDK，保留 Nginx 构建头文件。以下命令生成并复核 16 次启动。运行时检查由汇总器按场景再次核对，原始报告和串口日志保存在 `target/v1/evidence/module-{matching,previous,outside,tls}`。

```sh
bash tests/native/version.sh "$sdk" "$root"
tools/native/make-root.sh "$sdk" "$root/tls" tls
for case in matching previous outside tls; do
    prefix="$root/$case"
    ./glenda --offline --config x86_64-uefi-base image --release \
        --image-dir "$prefix-media" --rootfs "$prefix" >"$prefix-build.log" 2>&1
    status=0
    case "$case" in previous|outside) status=1 ;; esac
    python3 -B tests/native/system.py "$prefix-media/glenda.img" \
        --report "$prefix-run" --timeout 120 --status "$status"
done
python3 -B tests/native/modules.py "$root"
```

### 动态库、线程与信号中断

[应用](../../tests/native/cuts.c) 使用专门复制的测试 libc。只有 [独立构建](../../tests/native/cuts.sh) 在 [调用边界](../../tests/native/cuts.h) 加入注错，常规 sysroot、服务与应用源代码保持原样。最初的 [58 笔 B2 摘要](./native-cuts.json) 对应 `stage-cuts3-run`。[增加 TLS 和 FD 中断的四片 QEMU 结果](./native-paired-cuts.json)对应 `paired-cuts2`。四片都从同一个测试镜像启动，均完成 89 笔 B2，退出状态 0。可按以下命令复现。

```sh
tests/native/cuts.sh "$work/br/output/glenda" "$work/cuts"
"$glenda" --offline --config loongarch64-uefi-base image --release \
  --rootfs "$work/cuts" --image-dir "$work/cuts-image"
python3 -B tests/native/system.py "$work/cuts-image/glenda.img" --report "$work/cuts-run" \
  --expect 'Images before and after stage rolled back' \
  --expect 'Images and Threads replay once' \
  --expect 'Signals before and after action verified once' \
  --expect 'TLS before prepare and after abandoned' \
  --expect 'SCM_RIGHTS send recv before after one fd'
```

1. 先在 Images.stage 调用前返回 EINTR，再在成功响应到达但尚未交给装载器时中断，返回 EIO。两次事务均必须走放弃路径，RTLD_NOLOAD 与默认符号空间看不到对象。随后实际加载同一带 TLS 的库，核对不同线程的 TLS 初值及隔离。
2. 丢弃 Images 的启动、分段和发布，Threads 的准备和放行，以及 Signals 的选取操作的首个成功回执。向服务递交原号原参，只有第二份回执可以继续交付，测试要求返回值和内容逐字节一致。新线程启动一次，用户信号处理器运行一次。
3. Unix.P32 的动作安装没有请求号重放授权。在提交前中断后用只读查询确认仍为默认处置。在服务接受但向应用报错后再次查询，已装入的处理器必须可见。此处模拟的是本地响应丢失，未使来宾掉电。

4. Threads.prepare 在接纳前中断一次。在另一轮中让服务完成准备后丢失回执，按原请求查得同一线程号和绑定，再把错误 TLS 指针交给运行库。运行库必须放弃该预留，两个失败场景均未执行线程入口。随后启动正常线程验证 TLS 隔离及 join。
5. 对真实 socketpair 和管道的 SCM_RIGHTS 发送与接收，在提交前返回 EINTR，在成功返回后丢弃回执并报 EIO。未发送时检查队列为空，已发送后关闭发送端及原 FD。接收前中断必须保留空缓冲，接收后丢回执仍需在测试用控制区看到唯一带 CLOEXEC 的 FD，读管道数据并检查两个 EOF。控制区仅供测试检查实际效果，应用不能据此假设一般失败调用有合法返回值。对结果不明的发送和接收均不重发。

### Nginx 迁移期间的回执中断

额外的 `--web-faults` 用于三机独立故障试次，要求完整镜像、Nginx 迁移模式 12 和 transfer 1，不能与 `--bench` 或 `--web-libc` 混合。只有 A、B 获得开启注错的部署字段。使用常规撤离命令加此开关，分别测试两种文件路径。[四片八组报告](./native-nginx-interruptions.json) 均通过 TLS profile 0，分别完成 20 个 F9 或 21 个 F12 任务。每次有 32 次控制复核和五份计划的各两次本地复核。执行 `python3 -B tests/cluster/web_faults.py --matrix target/v1/evidence/cuts-{off,on}-{x86_64,aarch64,riscv64,loongarch64}` 可从原日志核验。

控制服务在首次正确处理后将响应替换为 UNKNOWN，发送方按原标识重查。实测覆盖 7、50、51、52、53、60 和 61。丢失首次 0522 放行结果后必须按原执行代次查询，禁止再次放行。[本地移交](../../services/management/nginx/interrupt.go) 在完成准备或提交后丢弃第一次成功返回，复核同一计划。A 的 TID 5 卷交接与 B 的四条线程均经历两个切点。原等待的 70 和 71 必须各发布一次且前后编号相同。诊断注错发生在来宾服务边界，未切断整个网络。

### 启动中断与撤离的同次验证

测试构建复制 `tools/native/build-web.sh` 的产物，只替换测试镜像的 libc 并增加带 TLS 的探针库。来宾在进入上游 Nginx 的 main 前运行 Images.stage、P32 和 SCM_RIGHTS 前后中断检查。进入 main 后 Nginx 本身创建的两条线程分别在 Threads.prepare 接纳前收到模拟 EINTR，在实际准备完成后丢弃第一份回执，按相同请求号取回并核对 TLS 绑定。仅把查回结果交给线程启动代码。复核要求启动检查只在 A 上出现一次，线程 4、5 各出现一次，B 不再执行初始化，控制面的原线程查询、等待代次、HTTP 原连接和全部响应内容均须通过。前三项属于同进程的启动探针，并非在 Nginx 任意业务调用中注错。该组不模拟调用边界上的机器掉电。

```bash
tests/native/cuts.sh "$work/web" "$work/paired" --web
for isa in x86_64 aarch64 loongarch64 riscv64; do
    for profile in 0 1; do
        method=off
        args=()
        if [[ $profile == 1 ]]; then method=on; args+=(--allow-isolated-rc); fi
        python3 -B tests/cluster/run.py "$isa" --glenda "$glenda" --root "$nodes" \
            --cold-only --timeout 290 --rxe "$rxe" --workload nginx --web 12 \
            --web-root "$work/paired/sendfile-$method" --web-faults \
            --profile "$profile" "${args[@]}" --report "$work/pair-$profile-$isa"
    done
done
python3 -B tests/cluster/web_faults.py --paired --matrix "$work"/pair-{0,1}-{x86_64,aarch64,loongarch64,riscv64}
```

客户端保留同一连接的响应主体读取时间戳。先读 4096 字节，暂停读取直到监督者核实 A 与其 RNIC 进程退出，再读 1 字节，后续每次最多读 4096 字节。最长空窗取原连接相邻进展时刻的最大间隔，包括随后复用该连接读取首页。调整值先从每个间隔扣除它与实际主动停读区间的交集，再重新取最大值。该值受客户端调度和缓冲影响，不能直接当成内核停跑时间。

按来宾实际成功的应用数据复制分层记录。F9 记录从文件读入提供者及回写用户地址的字节。F12 只在读入新缓冲时计数，重用未发送后缀不会再次计入。F11 分开记录用户输入、向量聚合及成功接纳的前缀，发送阻塞后重新收集的输入也会计数。TCP 提交尝试与确认前缀单列。各层之间会传递相同内容，不能把这些数相加作为文件长度。统计不覆盖 TLS、RC、驱动内部或 DMA 的全部复制。

[八组三机报告](./native-nginx-paired.json)来自 QEMU 11.2.0 全系统仿真。每个节点 1 个虚拟 CPU，Nginx 单 worker、2 条池线程。每组冷启动，请求大文件、并发范围、原连接首页和新连接范围，共 4 个请求，主体合计 524569 字节。TCP 接受的 525600 字节含响应头。每组都按应用层实际读写核验文件范围、哈希和任务回调。profile 0 固定 F9，profile 1 固定 F12，因此以下数据不能单独归因为传输方式或文件路径。

| 架构 | profile | 路径 | F11 用户输入 B | 等待登记 | 原始最长间隔 ms | 扣停读后 ms |
|---|---:|---|---:|---:|---:|---:|
| x86_64 | 0 | F9 | 526088 | 100 | 9433.9 | 356.3 |
| aarch64 | 0 | F9 | 526088 | 106 | 10349.0 | 467.7 |
| loongarch64 | 0 | F9 | 536328 | 102 | 7858.3 | 327.9 |
| riscv64 | 0 | F9 | 581608 | 104 | 7309.8 | 246.4 |
| x86_64 | 1 | F12 | 1031 | 110 | 10142.5 | 365.0 |
| aarch64 | 1 | F12 | 1031 | 117 | 13127.2 | 600.4 |
| loongarch64 | 1 | F12 | 1031 | 110 | 7120.0 | 296.4 |
| riscv64 | 1 | F12 | 1031 | 106 | 7543.9 | 283.1 |

### 服务级故障

[外部写对照](../../services/management/nginx/uncertain_test.go) 在独立回环 TCP 连接上分别于写出前与写出后返回相同的 UNKNOWN。两种情况下发送方只提交一次，通告进度均为零，重复操作和另一主体均未再次写入，Inventory 报阻塞项，release 被拒绝。接收方独立观察到 0 字节和完整的 19 字节。这是带真实外部接收者的服务级注错，未在正式来宾 HTTP 流上插入代理。命令 `go test -race -count=3 -v -run 'TestExternalWriteAmbiguous|TestPartialTransferAndUnknown|TestInterruptedBridge' ./services/management/nginx`。

- [服务集成测试](../../services/management/nginx/service_test.go) 使用双通路真实 TLS 1.3 和内存管道，替换 CPU、文件与 TCP 后端。F9 读取 128 KiB，F6 复制描述符后两别名顺序读取 13 和 11 字节，显式偏移 F12 从 17 发送 37 字节，重挂后普通读从 24 续读。重复移交准备和提交返回同一结果，改 Op 拒绝。撤离证据不全时拒绝释放 TCP。
- [故障测试](../../services/management/nginx/fault_test.go) 覆盖错误主体、同号改参、重复登记、满槽、取消、旧批 ACK 晚到和已取未交付。旧载体不能回写，新载体继续原批次。F9 在返回 5 字节后中断，下一次零进度返回 EIO，之后续读 7 字节，F1 仍从原共享偏移读取。F12 短传输先接受 7 字节，再遇 EAGAIN，余下 13 字节续传。外部结果不明时保留不确定状态、阻止重发并否决关机。重复查询和其他主体不能释放并发屏障。
- Unix 各服务的 control_test.go 验证 FD 别名、待转移权利、未读控制消息、信号掩码、待决信号和活动线程。迁移服务覆盖停止失答复核、旧映射代次拒绝、目标状态不明时保留责任。等待服务覆盖已领批次移交和部分回写。上述服务包在 Go race 模式下通过。这些故障注入属于服务级验证。
- 上述中断覆盖特定调用边界，未逐个打断 Nginx 的每一次动态库装入、信号登记和控制消息。最终撤离确认另行验收。仅服务级通过或缺少接收者证据的否决用例，均不计为成功撤离。分段读取时间与分层复制计数只适用于有相应观测记录的试次，不能据此推导网络完全无流量的时长、所有层级复制量或无插桩尾延迟。性能口径另见 [客户端测量](./native-nginx-bench.md)。完整的 §5 全项验收仍有缺口。
