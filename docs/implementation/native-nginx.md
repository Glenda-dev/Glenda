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

`br6` 的共享原生系统根共 7070604 字节，SHA256 为 `84cb2bdae22db125e3ef1244ec5678a56404da786c9b21d7efea9dd0f193899e`。清单检查通过后，四片加载器中的一般 Invoke 和 0407 停点均与编译所得两段汇编逐字节相符。旧清单只期待一次陷入，因此该轮首次打包后的检查失败。现有检查仍拒绝任何未识别的陷入。注意验收的单项镜像会调整 argv、权限和入口程序，其单项摘要另存。

本轮 `suite6` 与 `final6` 组合的 31 个单机用例均在四片复验通过，其中 12 个是拒绝用例。首轮启动参数检查将以双横线开头的版本特性解释成了命令选项，修复为 `--expect=值` 后用同一内核重跑了 nginx-V、web、send。调试日志中，HTTP 检查等待所有已入队编号各自出现一次回调，并要求数字后出现完整分隔符。`br6` 常规构建没有上游调试任务号，该检查只在带调试日志的试次触发。

`dynamic`、`threads`、`tls`、`pthread`、`fork`、`reuse`、`ports`、`limits` 八组各四片均退出 0。动态夹具覆盖启动、标准流、TLS、共享 libc、运行时加载和退出。N0 观察通过。N1 仍有下表列出的跨机及注错缺口，故后续阶段只报告各自的观察结果。

| 项目 | 已验证的路径与范围 | 尚缺 |
| --- | --- | --- |
| C1 | [四片类型视图](./native-views.json)、动态依赖与实际加载、131 个 UnixError、每片 218 个头文件 | 每项导出符号的运行时行为，及服务绑定实时消费视图摘要 |
| C2 | pthread 夹具的 errno、TSD、取消清理和 once 重试 | 迁移期间逐次核对清理次数 |
| C3 | 单机和跨机 ERRORCHECK 重入 EDEADLK、异主 EPERM、原主解锁 | 多次往返和进程共享锁 |
| C4 | 跨机条件唤醒、取消和重获锁，跨机 Word/Ready 登记及服务级队列重排 | 跨归属重排与取消、超时的实机交错 |
| C5 | 取消 join、竞争 detach，160 次 join 和 160 次 detach 重建，父 Port 保持期间连续更换 160 个子拥有者 | 长期未结记录的全量审计 |
| C6 | master fork、子 worker 建线程、异步文件及共享打开对象 | 任意映射组合的完整审计 |
| C7 | [fork.c](../../tests/native/fork.c) 对持锁、禁止转移资源及未知 DSO 拒绝，安全时子进程分配、建线程、装库及写标准流，父线程继续 | 更广泛 DSO 合同 |
| C8 | 单机及跨机 sigsuspend 与处理器，接管时核验处置和掩码，待决或活跃时否决 | 所有切点的信号 serial 实机追踪 |
| C9 | 单机及跨机 eventfd 两种模式、边沿及别名，Nginx 跨机 eventfd 回送，服务级已取未交付 | 已领未确认时的两种模式实机交接 |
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

- C3 由 TID 4 在 A 持有 ERRORCHECK 锁，迁往 B 后重入返回 EDEADLK。TID 3 仍在 A，异主解锁得到 EPERM。TID 4 在 B 成功解锁，随后 TID 3 可取得锁。
- C4 让 TID 5 在 A 等待条件，TID 4 在 B 等待同一个条件。A 离线后取消 TID 4 并发出通知。TID 5 沿原登记取得通知，TID 4 的清理回调必须重获 ERRORCHECK 互斥量才能解锁。join 核对 PTHREAD_CANCELED 和清理一次。
- C8 在 master 屏蔽 SIGUSR1 时进入 suspend 前停点。移交后接收 worker 的信号，处理器内再向自身发送，连续两次 suspend 核对 EINTR、交付次数和原掩码。没有在处理器活跃时强行迁移。
- C9 为普通及信号量 eventfd 各创建别名，原对象写 1 后消费 EPOLLET 通知，验证立即再取无事件。在 A 从别名再写 1，B 接手后要看到第二次边沿。普通对象读 2，信号量读两次 1，随后均返回 EAGAIN。已取未交付的异常切点另由服务测试覆盖。
- 同一打开对象的两个描述符在 A 读 13、11 字节，A 离线后在 B续读 13 字节，核对偏移 0、13、24 和全部 37 字节。B 申请新私有页、检查初值、创建新线程访问该页并登记 Word 等待。C11 实际耗尽 eventfd 配额，得到 EMFILE，释放一个名额后重新取得相同编号。

## 故障与否决

- [服务集成测试](../../services/management/nginx/service_test.go) 使用双通路真实 TLS 1.3 和内存管道，替换 CPU、文件与 TCP 后端。F9 读取 128 KiB，F6 复制描述符后两别名顺序读取 13 和 11 字节，显式偏移 F12 从 17 发送 37 字节，重挂后普通读从 24 续读。重复移交准备和提交返回同一结果，改 Op 拒绝。撤离证据不全时拒绝释放 TCP。
- [故障测试](../../services/management/nginx/fault_test.go) 覆盖错误主体、同号改参、重复登记、满槽、取消、旧批 ACK 晚到和已取未交付。旧载体不能回写，新载体继续原批次。F9 在返回 5 字节后中断，下一次零进度返回 EIO，之后续读 7 字节，F1 仍从原共享偏移读取。F12 短传输先接受 7 字节，再遇 EAGAIN，余下 13 字节续传。外部结果不明时保留不确定状态、阻止重发并否决关机。重复查询和其他主体不能释放并发屏障。
- Unix 各服务的 control_test.go 验证 FD 别名、待转移权利、未读控制消息、信号掩码、待决信号和活动线程。迁移服务覆盖停止失答复核、旧映射代次拒绝、目标状态不明时保留责任。等待服务覆盖已领批次移交和部分回写。上述服务包在 Go race 模式下通过。这些故障注入属于服务级验证。
- 尚未在全部架构上逐个中断每次动态库装入、TLS 准备、信号登记、FD 回送和撤离最终确认。仅服务级通过或缺少接收者证据的否决用例，均不计为成功撤离。客户端单调时间中的暂停包括刻意不读、监督检查和恢复等待，不能据此给出最长网络空窗、锁等待、实际复制量或无插桩尾延迟。性能口径另见 [客户端测量](./native-nginx-bench.md)。完整的 §5 全项验收仍有缺口。
