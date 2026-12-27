# XNU ARM64 与 KHI 的单核移植

本目录交付按 KHI 单核配置移植的 Apple XNU Mach 内核启动路径。它使用经裁减的上游内核入口、任务和线程创建路径，执行两个内部任务，尚未启动完整 XNU、BSD 进程或 Darwin 用户空间。冻结文档 CHIMERA §5.3 指定的 Apple xnu-12377.1.9 可显式选择，提交 `f6217f891ac0bb64f3d375211650a4c1ff8ca1ea`。默认保持 Apple xnu-12377.121.6，提交 `ac9718fb1af618d5ce8678d0dc6e8a58f252216f`。不依赖 XNULinux、FKI 或 Linux 内核模块。只在隔离的 QEMU 内验证。

可选的 [ARM64 基础 FP/SIMD 配置](../../tests/virtualization/khi/simd.md)由 `KHI_SIMD=1` 启用。支持两项内部任务的 520 字节扩展状态。默认构建仍拒绝非默认向量，二者均未开放 SVE、SME 或 PAC。

## 上游版本与适配边界

两条源码线都已构建和启动。构建脚本按版本检查固定提交及上游目录。下文既有功能记录和扩展选项的实测范围以默认 .121.6 为准，冻结版的验证范围见下节。XNULinux 仅供参考，未引入其对象、宿主接口或 Linux 模块。

## 复现

在仓库根运行。需要完整 Git 工作树中的 Apple XNU 和 bootstrap_cmds，Linux 主机上的 Bash、Bison、Flex、Python 3、Clang、LLD、LLVM 工具、Go、Rust 及 QEMU。验证环境使用 Clang 23.1.7。保留上游许可证及源文件，编译适配只写临时目录。已有同版本源码及 MIG 时可从第二段开始。

```sh
mkdir -p target/v1/src
git clone --branch xnu-12377.121.6 --depth=1 https://github.com/apple-oss-distributions/xnu.git target/v1/src/xnu-12377.121.6
git clone https://github.com/apple-oss-distributions/bootstrap_cmds.git target/v1/src/bootstrap_cmds
git -C target/v1/src/bootstrap_cmds checkout --detach c71d2d72
bash tools/mig/build.sh target/v1/src/bootstrap_cmds target/v1/mig
```

```sh
out=$PWD/target/khi-mach
fixture=$PWD/target/khi-fixture
bash tools/xnu/build.sh "$out" target/v1/src/xnu-12377.121.6 target/v1/mig/bin/mig
bash tests/virtualization/khi/build.sh "$fixture"
python3 -B tests/virtualization/khi/test_audit.py
python3 -B tests/virtualization/khi/test_check.py
GLENDA_KHP="$out" go test -race -count=1 ./services/virtualization/chimera/...
go vet ./services/virtualization/chimera/...
GLENDA_XNU="$out" VM1_ROUNDS=0 bash tests/virtualization/hal/run.sh
```

### CHIMERA §5.3 冻结版

复用上文的 MIG。单独保存两个版本的产物。只改变源码目录不会切换版本，提交不符时构建失败。冻结版要求上游编译目录不含其他本地文件。下列离线命令检查两种版本各自的硬件和托管 ELF、入口和 KHP1 内容，并验证互换版本后会被拒绝。

```sh
tag=xnu-12377.1.9
git clone --branch "$tag" --depth=1 https://github.com/apple-oss-distributions/xnu.git "target/v1/src/$tag"
frozen=$PWD/target/khi-mach-1.9
KHI_XNU="$tag" bash tools/xnu/build.sh "$frozen" "target/v1/src/$tag" target/v1/mig/bin/mig
python3 -B tests/virtualization/khi/versions.py "$out" "$frozen"
```

在隔离 QEMU 上分别启动两个后端，显式指定冻结版。检查器对这一路径还要求每次启动提交相同的 KHB1 字节摘要。使用 `--dev-slice` 时仅验证 AArch64 开发片。

```sh
python3 -B tests/virtualization/khi/check.py "$frozen" --xnu-version "$tag" \
  --glenda target/cargo/debug/glenda --release --dev-slice --offline \
  --report target/khi-mach-1.9-report
```

[冻结版四切片复验](../../tests/virtualization/khi/xnu19-four.json)和[原默认版四切片复验](../../tests/virtualization/khi/xnu1216-four.json)分别使用上面的启动检查，去掉 `--dev-slice`，加 `--rounds 2`，按版本传对应产物和 `--xnu-version`。两版共八次在隔离 QEMU 的 AArch64 上运行。每次完成 286 条控制请求。在同一版本内，两种后端与两轮重启的 KHB1 摘要均一致。四切片数指 Glenda 启动介质，Mach 载荷仍只适配 ARM64。全量 BSD、物理隔离和硬件时延不在这组证据内。

| 接口 | .1.9 | .121.6 |
|---|---|---|
| VM map | 同时维护上游链表和红黑树。嵌入式树根必须清空，退出时另查链表哨兵。旧式 holes zone 在一个 16 KiB 页上容纳 512 个描述符。 | 标量 B+ 树，独立的表项锁及节点 zone |
| 调度引导 | 保留 `kernel_bootstrap` 中显式调用的 `sched_init`，随后初始化时间基准 | 由上游 STARTUP 表触发 |
| 线程控制 | `thread_suspend` 与 `thread_resume`，拒绝对内核工作线程的恢复和重复恢复。此版没有独立的 legacy 类型参数。 | 校验 normal 与 legacy 两种参数，拒绝错配及重复恢复 |
| IPC 和线程账本 | 先建立 `thread_ro` 并在其中保存控制端口。上游动态模板只接纳一个 cpu_time 表项，禁止扩容。 | 线程对象保存端口，静态账本模板 |

冻结版随附的公开源码缺少部分私有构建头。KHB1 不接收 iBoot 参数，未使用的命令行数组沿用该版头文件中模拟器的 1024 字节上限。未启用其他 Apple 特性、VM 调试、代码段改写、压缩器或交换。两条路径均使用核准的 64 KiB 承载栈和显式续执行。没有更改 KHI 权限、KHB1 布局、虚拟机隔离或托管信任边界。

2026-12-27 的[冻结版记录](../../tests/virtualization/khi/xnu19-report.json)来自 AArch64 单片、release、普通 TCG、kernel 管理部署。硬件和托管各运行一次，KHB1 均为 416 字节，摘要为 `d39310a061304635de4acd4c4806c3f5b69b3872c6a5dac9388e60ea63711426`。两者均完成 286 个控制请求，经过 A 阻塞、B 唤醒 A、定时器触发 B 重新入队、两个内部线程恢复并退出、回收账本和排空 DualQ。硬件和托管分别记录 429、425 次监督调用，常驻栈写入深度分别为 1664、1536 字节。这些是本轮观测值。未据此验证冻结版的可选 SIMD、重映射、多核迁移或 Darwin 用户空间。

### 默认版集成

HAL 命令只覆盖硬件路径的独立验证。已构建 Glenda CLI、UEFI 和服务镜像后，分别执行双后端集成检查。若 CLI 在其他目录，替换 `--glenda` 路径。

```sh
python3 tests/virtualization/khi/check.py "$fixture" --glenda target/cargo/debug/glenda --dev-slice --offline --report target/khi-fixture-report
python3 tests/virtualization/khi/check.py "$out" --glenda target/cargo/debug/glenda --dev-slice --offline --report target/khi-mach-report
```

默认四片验收省略 `--dev-slice`。压力测试需将 `KHI_WRAP=1` 传给构建命令，可为夹具和 Mach 分别启用。运行时每批最多发布 32 个真实控制请求，不预设索引。最后几个请求逐一比对 avail 和 used 的 65535、0、1 与绝对序号 65537。检查器读取载荷元数据，核对两后端配置相同、命令进度、镜像切片数、内核摘要及承载者结算，并写入报告。硬件后端以 0323/0324 逐段访问 RAM，隔离 QEMU 调试构建在此项耗时较长。

```sh
KHI_WRAP=1 bash tests/virtualization/khi/build.sh "$fixture-wrap"
KHI_WRAP=1 bash tools/xnu/build.sh "$out-wrap"
python3 -B tests/virtualization/khi/check.py "$fixture-wrap" --glenda target/cargo/debug/glenda --offline --placement both --report target/khi-fixture-wrap --timeout 420
python3 -B tests/virtualization/khi/check.py "$out-wrap" --glenda target/cargo/debug/glenda --offline --placement both --report target/khi-mach-wrap --timeout 420
```

每个目录独立生成 `xnu.khp` 与 `hosted.khp`。同名前缀的 JSON 记录工作负载、后端、长度与摘要，ELF 可用于符号化。硬件入口 GPA 为 `0x40000000`，托管的预链接入口 VA 为 `0xfffffffec0000000`。XNU 的 `mach.version` 和 `mach.symbols` 分别记录上游版本与链接后符号。`mach.reachable` 列出链接入口及各引用在全局死代码删除后保留的 IR 函数，包含调度表引用，不能据此推断实际执行覆盖率。单独的 `KHI fixture` 无 Apple 代码，不参与 `XNU Mach` 通过判定。临时测试的 SHA-256 一致性校验不能代替监督者的映像批准。

## 控制环和慢操作同时占满

新构建的两种载荷在 JSON 中登记 `slow_records=64`。客体逐次复位虚拟网卡并保留 64 个终局，每次重查目录代次。第 65 次复位须返回 NoResource 且网卡代次不变。对首个记录使用错误 originalSeq 必须失败。终局后的 Cancel 不改写 Poll 结果。此时 64 个记录都未 Forget，客体占满控制环的 32 对描述符，直接执行 Yield、Idle 和控制台通知。Mach 路径还会在第一次任务阻塞期间再次占满控制环，独立提交两次块读并读取中断状态。最后按原序号读取并释放所有记录，旧号应失效，下次复位必须使用新号。

这验证的是 64 个已终局但仍占用配额的记录。虚拟设备由单个承载者串行排空，不声称并发运行了 64 项物理设备操作。同一控制批次中对 Pending 进行 Poll、Forget 和 Cancel 的竞争由 Go 测试对两个 RAM 提供者分别验证。

完整四片复验可叠加 16 位索引回绕、资源和访问探针、独立 CPU 迁移、硬件 SPI 64 专用电平。需要普通多线程 TCG。

```sh
KHI_WRAP=1 bash tools/xnu/build.sh "$out"
python3 -B tests/virtualization/khi/check.py "$out" \
  --glenda target/cargo/debug/glenda --offline --release --placement both \
  --links --access-probe --resource-probe --move-probe --timeout 260 \
  --report target/khi-mach-pressure
```

`--links` 在硬件 KHI 上只建立 kind 2 绑定。Notify 仍是 HVC 0xC6004703。报告中检查陷入与退出数相等、门铃加速命中为零、SPI 64 的上报次数为正偶数，并在退役后用旧绑定再次上报，确认收到 Stale。托管模式不选择这个硬件选项。VM1 Linux 另行覆盖 kind 1 的精确 MMIO 写门铃。

## 运行路径与移植范围

* `tools/xnu/build.sh` 验证上游提交和工作树。MIG 生成内核与客户端接口。Clang 以 Apple ARM64 数据布局输出 LLVM IR。链接时保留实际入口和已启用的上游 STARTUP 记录，转成 AArch64 ELF。构建检查 VM、IPC、任务、线程、DualQ 和续执行入口，拒绝未支持的 Apple typed allocator。源码变换均在临时目录内执行。
* `start.h` 按 ARM 顺序准备启动线程、时钟、处理器和启动表。Apple 的 `kernel_startup_bootstrap` 使用 BSD qsort 排序。`tools/xnu/bootstrap.py` 从上游 `kernel_bootstrap` 保留规模配置、`vm_mem_bootstrap`、启动表分派到 MACH_IPC、线程模板、时钟、任务与线程初始化，随后恢复[可重启范围、活动 ID、主机统计和异常初始化](../../tests/virtualization/khi/late-startup.md)。KHI 提供引导栈和设备。适配的 [kernel_thread_create](../../tests/virtualization/khi/kernel-thread.md) 由独立内核线程接手初始静态线程的状态，在登记的常驻栈上继续调度并建立 SYSTEM_CLOCK 服务。调用启动表到达 OSLOG 阶段不表示已启动 Apple 日志服务。
* `vm.c` 和 `tools/xnu/vm.py` 用 27 个常驻 16 KiB 内核页、原生 `vm_page_init`、zone 元素大小与粒度算法、`vm_object_bootstrap`、`vm_map_init` 和 `vm_fault_init` 建立有界内存模型。zone 固定容量、不可增长，分配和释放依赖私有位图。内核与任务的 VM map 使用上游标量 B+ 树。页面和表项的压缩指针相对于当前 KHP 基址编码。此配置没有全量 zalloc、缺页修复、换页、内存继承或 Apple 物理映射管理器。
* `ipc.c`、上游 `ipc_space`、`ipc_entry`、`ipc_task_init`、`ipc_thread_init`、`ipc_kobject_alloc_port`、`ipc_port` 和 `ipc_mqueue` 初始化内部空间与控制端口。激活检查名称隔离、释放后原代次失效、端口与所有者绑定。仅允许固定容量、不可导出的私有名称。表项顺序和代次周期固定，不具备 Darwin 的随机化或外部消息端口语义。清理要求端口无发送权、无在途消息、无观察者、仅有初始引用。保留内核任务及其控制和名称端口。
* 适配的上游 `task_init`、[task_zone_init](../../tests/virtualization/khi/task-zone.md) 和 `task_create_internal` 建立 kernel_task、A 和 B。只接纳两个私有 ARM64 无父进程任务。[thread_zone_startup](../../tests/virtualization/khi/thread-zone.md) 建立固定线程 zone，`thread_init` 建立[线程账本模板](../../tests/virtualization/khi/ledger.md)。`thread_create_internal` 为 A 和 B 分配线程和账本，接入上游模板、线程锁、引用计数、[DualQ 分时优先级](../../tests/virtualization/khi/priority.md)、紧凑 ID、队列和计数。由单核承载者串行化任务登记，禁用动态扩张。无 BSD uthread、进程凭证、coalition、task 级账本、turnstile 分配和完整销毁守护线程。退出检查线程表、VM map 树、IPC、紧凑 ID、DualQ 和可运行数恢复基线。
* A 在等待期间以 `task_hold_locked` 叠加两次任务保留，再经 `thread_suspend_internal` 挂起线程，跨 KHI 设备操作保持 APC 待处理。B 两次 `task_release_locked` 后核对线程仍有独立挂起，再经 `thread_resume_internal` 恢复。旧式恢复和重复恢复必须失败。单核承载者在受控续执行边界清除已结算的 APC，不处理其他来源的 APC 或已停泊线程。
* 两任务各自通过适配的上游 `task_terminate_internal`、`thread_terminate_internal` 和 `act_abort` 退出。核验重复终止的错误码后切回引导线程，由 `thread_terminate_queue_invoke` 同步汇总计数，检查终止队列，再由 [task_deallocate_internal](../../tests/virtualization/khi/wait-and-release.md) 在最后引用释放时回收任务。仅支持当前单线程、无外部端口持有者的私有任务。未运行异步回收守护线程、BSD 退出和崩溃报告流程。
* `machine.c` 使用上游 DualQ 选择、[线程启动和入队](../../tests/virtualization/khi/thread-start.md)、[FIFO 等待和唤醒](../../tests/virtualization/khi/wait-and-release.md)与 AST 判定。`carrier_switch_context` 和 `carrier_call_continuation` 将物理栈切换改为显式续执行，保存逻辑 SP、TLS、活跃寄存器与下一入口。A 阻塞后占满全部 32 个控制请求，再经独立队列两次读取同一扇区，核对两个缓冲区与完成中断。控制环在两次读取期间不得提前完成，排空并确认中断后由 B 唤醒 A。B 的时间片由 KHI Timer 到期事件结束，经过 DualQ 的 AST_PREEMPT 判定后重新排队。任务选择本身不占 KHI 命令槽。
* `pmap.h` 使用上游 ARM64 页表几何和 `pmap_pte` 遍历。两任务共用 4 KiB 粒度的逻辑 TLS 和栈地址，各自拥有不同后备页。解析首先检查 VM map 的写权限，再核对逻辑页号范围。保护页不可解析。退出撤销 PTE 和 VM 表项。此逻辑地址空间不提供内部内核线程之间的硬件隔离。
* `svc.h` 和 `trap.h` 在托管模式与 Glenda 外部线程联调。专用 EL0 程序位于独立用户根，借用 A 的两个已清空用户页，实际执行四次 SVC。X16=-89 由上游 `mach_timebase_info_trap` 回写用户栈。随后两次 X16=-43 经过 [mach_generate_activity_id](../../tests/virtualization/khi/activity.md) 分配连续编号。受信入口复核 SP、PC、原 workSeq、返回值和写入数据。监督者完成三次 action 2 和一次 action 3，撤销映射后才重建 A 的内部续执行记录。仅验证此受控 EL0 工具，没有 Darwin 装载器、任意外部用户线程或 BSD 调用。
* `admission.h` 对每次任务切换检查保存区、实际常驻栈范围、逻辑任务 SP、TLS 与线程身份。对两个任务的状态副本分别注入越界和错位 SP、错误 TLS、保留 x18、标记 PC、[非默认 PSTATE、x29、LR、FAR、ESR](../../tests/virtualization/khi/registers.md)、FPCR、向量和不支持的调用号，要求拒绝。标记 PC 用于验证地址不匹配时拒绝，未执行真实密钥签名或认证。`tools/xnu/audit.py` 检查最终反汇编，测试中的 TPIDRRO、真实抢占掩码、PAC/AUT 和未批准的 FP/SIMD 等禁止指令仅编译和反汇编。载荷使用 64 KiB 常驻栈。此检查不构成任意输入二进制的安全证明。

## CHIMERA §5.3 现场记录

2026-12-26，AArch64 UEFI、QEMU TCG、GMI1 正式四片包。XNU KHI 载荷在两个管理模式、两个后端各启动一次。四次均实际经过 A 阻塞、叠加保留、B 唤醒、定时器 AST 抢占、A 与 B 恢复退出、APC 回收、DualQ 排空及 KHI Leave。计数会随调度变化，不能用作固定阈值。

| 管理模式 | 硬件归还与恢复 | 托管许可 | 受信代码内物理抢占 | 托管计费 ticks | 外部 SVC |
|---|---|---:|---:|---:|---:|
| kernel | 82 / 82 | 164 | 38 | 3299193 | 2 |
| user | 84 / 84 | 160 | 40 | 3542051 | 2 |

硬件挂起状态各完成根扫描，托管 EL0 线程各执行一次恢复和一次终止，私有根均已撤回。两者共用上游适配代码与机器状态检查。内核线程的私有逻辑栈与 TLS 在常驻承载栈上由续执行记录维护。未执行具有独立硬件地址空间的两份 Darwin 进程。需要完整 Apple pmap、TPIDRRO_EL0、PAC 密钥、超出上述基础集的扩展状态、任意 SVC 或多核迁移的配置均不受本移植支持。

同一 GMI1 产品另运行独立互操作夹具，四次均实测 32 槽占满、控制台进展和 `avail used 65535 0 1 seq=65537`。这批回绕数据只属于 KHI 夹具。要重新取得 Mach 现场结果，在上述 `check.py` 命令中使用 `"$out"`、`--placement both` 并省略 `--dev-slice`。摘要与各轮日志索引由检查器写入报告目录。

### 叠加满载、跨核交接和电平绑定的四片复验

后续独立重建了 `xnu-12377.121.6` 的 Mach 载荷，执行上文的 `KHI_WRAP=1` 组合命令。2026-12-26 复验使用普通 QEMU TCG 与 release，单个客体逻辑 CPU。FatELF 的四个切片经构建检查，实际开机均为 AArch64。每种管理部署在两个后端共用相同的管理包摘要。下表仅为此轮计数，宿主负载会改变交接和定时器次数。

| 管理部署 | 后端 | 管理执行级 | 设备桥调用 | 0905 交接及恢复 | 托管许可 | 托管载荷内物理抢占 | 托管计费 tick |
|---|---|---|---:|---:|---:|---:|---:|
| kernel | 硬件 VM | EL2 | 4506 | 2383 | — | — | — |
| kernel | 托管 | EL1 | 2486 | — | 2527 | 38 | 7653898 |
| user | 硬件 VM | EL0 | 4511 | 2381 | — | — | — |
| user | 托管 | EL0 | 2569 | — | 2606 | 34 | 6980850 |

硬件 VM 的 Mach 内核运行在虚拟 EL1。其映像由 EL2 的 Stage 2 隔离。两次均以 0328 控制 SPI 64，经过拉高与撤线后完成解绑，退役 ID 未能再次上报。托管的 Mach 内核在受信宿主执行环境中运行，KHS1 在入口绑定受核准的能力、栈和 TLS。两个部署均观察到 22 次 execution IPC，两个外部 EL0 地址空间使用同一受控故障接收者，A 的后续 SVC 在 CPU 1 执行。外部 EL0 线程与 Mach 内部两个逻辑任务分别计数。硬件 VM 的 Stage 2 隔离性质不能推及托管内核。

复验可比对本次 XNU 的 KHP1 摘要。硬件包为 `dfc3e8a4c17d19054b78be1cee11c2d53ba065d5d7205afe1bf55862b5ee6bc8`，托管包为 `80192883e0aff197545d0fe9fedc23bce58e0f6f8832307f2a797fbc546a0d49`。原始计数、管理包和日志摘要保存在 [本轮检查报告](pressure-report.json)。编译工具、版本及映像输入变化会影响产物摘要。

### ARM64 续执行与满载召回

重新构建时按[共同启动配置](../../tests/virtualization/khi/common.md)设置选项。旧报告只对应各自的映像摘要。当前 Mach 载荷在等待、量子到期和重新入队时使用上游 [ARM64 状态双向转换](../../tests/virtualization/khi/context.md)，核对任务身份、逻辑 SP、TLS 和寄存器。任务跨调度保留[私有 IPC 名称](../../tests/virtualization/khi/rights.md)，退出前释放引用。启用换页时 A 的逻辑栈在等待期间[撤下并迁到新页](../../tests/virtualization/khi/remap.md)。

启用相应选项后，测试还要求[真实登记的满环 Idle 召回](../../tests/virtualization/khi/recall.md)、[复位后迟到结果丢弃](../../tests/virtualization/khi/deferred.md)和[两条入口的物理定时器中断样本](../../tests/virtualization/khi/hardware-sample.md)。[SPI 64 对照](../../tests/virtualization/khi/spi.md)分别记录使用直接电平更新与生产者绑定时的输入线变化。

## 验收边界

硬件模式校验 Go 交接次数非零、恢复次数相同及挂起根扫描。托管模式分别核对 EL0 故障结算和受信执行期间实际发生的物理抢占。两者均核对 KHI 事件、存储读回、任务阻塞与唤醒、时钟到期、任务退出及资源回收顺序。外部 EL0 程序可以跨核交接，Mach 内部任务仍限单核。硬件后端验证 Glenda 管理堆的收拢和旧回调拒绝，尚未覆盖托管 XNU 与标准 Go 收集器同时运行、真实设备热拔除或 Darwin ABI。单核启动策略收到有效 Leave 后，监控器撤去 RAM 与设备回调地址，停止提供代理访问，终局和回收由监督者结算。宿主 Go 测试强制 GC 后重新投递带旧状态的计时器、设备通知、执行许可和 Leave，要求全部拒绝且监控器不变。该测试不证明客体内 Go STW。慢操作用独立记录保留结果。KHI 直接通知始终经过 0xc6004703。硬件优化只在完成端使用 0326 kind 2 和 0328，不登记 MMIO 门铃。

构建还使用未裁减的上游启动、任务、线程与 IPC 源文件，结合当前机器适配模块，以 `kernel_bootstrap` 为根单独生成 `mach.bootstrap-externs`。这份清单含最终 ELF 运行库能供应的符号，未递归跟踪所有缺失模块。可用 `wc -l` 查看当前编译配置的外部依赖数量。完整路径仍需 `pmap_create_options`、`pmap_switch`、`mac_policy_init`、`workq_init` 等。本配置不运行 IOKit、BSD、平台代码签名、MACF 和 Apple 启动守护线程。诊断模块不会链接进 KHP。
