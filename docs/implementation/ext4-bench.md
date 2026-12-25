# ext4 连续块分配与释放

[分配器](../../services/fs/ext4/guest/alloc.go)按原有次序寻找第一个空闲块。同一块组内连续可用的块可以一次修改位图、组描述符和超级块并计算校验和。[写入路径](../../services/fs/ext4/guest/write.go)还会在请求末端、原有映射、extent 长度上限和保留区域前停止。根节点已满时，先保留一个数据块，再按原有次序尝试申请叶节点。释放横跨块组的 extent 时按组拆开。

## 兼容性与边界

可在原有服务接口下重新构建替换。没有更改磁盘格式、IDL、授权范围、错误映射或日志协议，现有卷无需转换。发布仍需由构建工具生成相匹配的签名启动索引。目录与 inode 继续单项分配。成功写入前缀后的 ENOSPC 返回实际字节数，尚未写入则返回错误。新分配块仍先清零，逐块登记脏位。已有文件的覆写通常不经过新分配路径。

[单元测试](../../services/fs/ext4/guest/run_test.go)覆盖块组切换、跨组释放、部分成功、空洞中已有映射、根节点扩展回滚，以及批量与逐块操作的内容、位图和计数对照。宿主端 [guestjournal](../../tests/guestjournal) 测试覆盖 4、6、8 GiB 稀疏卷、三架构 Alpine 夹具、满日志、刷盘失败与模拟断电。大卷测试仅验证几何、建文件及读回。还需要在大卷中测接近满盘、长时间高碎片负载、实际硬件断电和完整编译耗时。写入仍支持 inode 内部 extent 或单个外部叶节点，未增加深树和未写入 extent 的写支持。

## 试验设计

源码基线为 `038017659ffa5406121b6ab4e8a37c7eaf8d5183`，在同一构建路径仅替换 `ba79937b50fdfb5e0cf8f61a23de75d34dccc54e` 中两个 Go 源文件。两版内核、三份 EFI、绑定表、其余 23 个服务逐字节相同，服务差异仅为 `m0000008.fat`。启动盘 SHA-256 如下。

- 对照 `24e089b5492f2483dde98185e92ee417b9bc912177ed1aaafe23f4560391bd30`
- 试验 `b7ee33704080434a63d4e7233fc837017ca440b8077995d5821d8ebd00c8f4b6`

QEMU 11.2.0 TCG 单 vCPU，ARM64 virt/cortex-a72、RV64 virt/rv64、AMD64 q35/max。每次启动使用 2 GiB 内存和同一架构 256 MiB Alpine 系统卷的独立副本。副本位于宿主 tmpfs。每个工作负载在每架构每版本各启动一次，固定宿主 CPU 30。该组串行测试，其他宿主负载并存。轮次来自同一次启动，不能据此断言小幅差异有统计显著性。仅代表此来宾和卷配置，不代表物理介质吞吐。

[来宾程序](../../tests/selfhost/ext4.c)使用 CLOCK_MONOTONIC 计时。每轮新建一个空文件，连续写 32 MiB，再用相同内容覆写相同区域，逐次 pread 并 memcmp 全部数据，然后 ftruncate 到零。打开、关闭、删除及退出检查点在计时外。每阶段计入期间触发的自动日志提交。读校验包含来宾逐字节比较，不能当作纯读取性能。先做 64 KiB 请求，再做 4 MiB 请求，各三轮。

### 首次对照

早期脚本先跑对照，再跑试验。下表为三轮中位数，单位微秒。箭头左侧为对照，右侧为试验。

| 架构 | 请求 | 新写 | 覆写 | 读取并比较 | 截断 |
|---|---|---|---|---|---|
| aarch64 | 64 KiB | 431531 → 248886 | 205995 → 217282 | 2783858 → 2804681 | 147270 → 390 |
| aarch64 | 4 MiB | 328712 → 133362 | 127596 → 126903 | 2762933 → 2744044 | 147964 → 435 |
| riscv64 | 64 KiB | 672936 → 166493 | 198197 → 146364 | 3061836 → 3050760 | 427370 → 328 |
| riscv64 | 4 MiB | 551746 → 90132 | 97792 → 92338 | 3043653 → 3037824 | 427490 → 280 |
| x86_64 | 64 KiB | 408980 → 223064 | 191492 → 206802 | 2865803 → 2834141 | 156288 → 466 |
| x86_64 | 4 MiB | 300518 → 106725 | 109607 → 105329 | 2823779 → 2791223 | 156364 → 550 |

64 KiB 覆写在 ARM64 和 AMD64 上分别慢 5.5% 和 8.0%。试验版 4 MiB 请求组首轮截断分别耗时 24875、22399、27167 微秒，后两轮分别为 433/435、280/278、444/550 微秒。首轮保留在样本中。串口显示期间存在自动日志提交，未逐调用标记提交耗时，无法确认全部离群原因。

### 独立覆写复测

正式脚本改为每架构先跑试验、再跑对照。单独一组先写满 32 MiB，再用 64 KiB 请求连续覆写七轮。每轮改变每个请求的首字节，最后在计时段外逐字节核对。每行从左到右为七个样本，单位微秒。

| 架构 | 版本 | 七轮覆写耗时 |
|---|---|---|
| aarch64 | 对照 | 207264 / 200515 / 227486 / 203551 / 205610 / 207744 / 226597 |
| aarch64 | 试验 | 204963 / 204441 / 226049 / 202638 / 201443 / 205038 / 225014 |
| riscv64 | 对照 | 208309 / 194859 / 217498 / 204271 / 196270 / 192257 / 215548 |
| riscv64 | 试验 | 150734 / 148485 / 179570 / 152475 / 149320 / 148203 / 166260 |
| x86_64 | 对照 | 183945 / 192096 / 210987 / 193660 / 189950 / 191814 / 222281 |
| x86_64 | 试验 | 196042 / 191113 / 207691 / 191001 / 196335 / 191495 / 211342 |

中位数 ARM64 从 207264 降至 204963 微秒，RV64 从 204271 降至 150734 微秒，AMD64 从 192096 升至 196042 微秒。ARM64 的首组退化未在此负载复现，AMD64 仍慢约 2.1%。该组改变了分配和日志提交的相对位置，不能直接与首次对照的覆写列合并。

### 正式脚本的完整循环

按 ARM64、RV64、AMD64 顺序，64 KiB 请求的新写中位耗时分别下降 42.9%、73.2%、45.4%，4 MiB 请求分别下降 60.9%、82.9%、66.6%。AMD64 的 64 KiB 覆写中位数从 189495 升至 193823 微秒，慢 2.3%。4 MiB 请求的首轮截断在各架构仍明显慢于后两轮。各格为三轮原始样本，单位微秒。这里的运行与首次对照分开统计。

| 架构 | 版本 | 请求 | 新写 | 覆写 | 读取并比较 | 截断 |
|---|---|---|---|---|---|---|
| aarch64 | 对照 | 64 KiB | 429362/422784/438152 | 206281/230004/208335 | 2766344/2777368/2775191 | 147514/146796/146691 |
| aarch64 | 对照 | 4 MiB | 339122/318877/318244 | 103203/124853/128021 | 2756969/2730820/2756775 | 176664/149700/146386 |
| aarch64 | 试验 | 64 KiB | 251928/245098/240945 | 201571/224139/203704 | 2754498/2737839/2765631 | 1328/367/369 |
| aarch64 | 试验 | 4 MiB | 161707/124574/122698 | 100748/124593/124445 | 2748966/2721375/2773737 | 26048/421/540 |
| riscv64 | 对照 | 64 KiB | 706537/661705/667214 | 203134/202913/180788 | 3153854/3082772/3081728 | 429168/428651/431996 |
| riscv64 | 对照 | 4 MiB | 584637/548085/552009 | 81335/94074/96534 | 3094637/3159686/3077906 | 457648/441909/428095 |
| riscv64 | 试验 | 64 KiB | 199482/178501/161088 | 149870/161831/135447 | 3093782/3073604/3171393 | 1122/257/306 |
| riscv64 | 试验 | 4 MiB | 118652/92486/94594 | 78645/94008/95445 | 3068025/3046807/3064225 | 22390/292/285 |
| x86_64 | 对照 | 64 KiB | 427125/414343/404178 | 189434/210151/189495 | 2888481/2852404/2904218 | 157273/155837/156426 |
| x86_64 | 对照 | 4 MiB | 340567/335442/300932 | 93576/110552/112701 | 2844363/2834288/2876651 | 194408/157947/162908 |
| x86_64 | 试验 | 64 KiB | 266162/219717/226187 | 193823/214158/189429 | 2847254/2852808/2879020 | 1600/454/401 |
| x86_64 | 试验 | 4 MiB | 149129/102743/112047 | 89304/109495/114002 | 2829204/2803347/2873577 | 25684/434/616 |

## JBD2 核验

[审核脚本](../../tests/selfhost/ext4.py)核对成对运行的 CPU 和设备参数、根卷源摘要、来宾程序摘要、带标记的命令退出码、样本数量、串口摘要、刷盘及回收状态。逐笔对照两版的 `GLENDA:COMMIT` 序号和块数。正式组在退出后直接读取日志 inode 8 和最后一次事务留下的描述符头、提交头，检查魔数 `0xc03b3998`、类型 1 和 2、序号、下一序号、空日志指针和恢复标志。以下为 4096 字节块号。

| 负载 | 提交序号 | 最后事务块数 | 描述符块 | 提交块 | 下一序号 |
|---|---:|---:|---:|---:|---:|
| 完整循环 | 1–37 | 6 | 32802 | 32809 | 38 |
| 单独覆写 | 1–27 | 1321 | 32802 | 34126 | 28 |

每对的提交序列与块数相同。退出时 `s_start=0`，恢复标志已清除，最后一次同步统计为 `count=1 barriers=6`。前序事务由串口逐笔记录，磁盘核验仅针对最后一笔残留头。脚本另以 `e2fsck -fn` 检查文件系统，并通过 debugfs 逐字节比对另写的 4 MiB 加 37 字节文件。产物 SHA-256 为 `9f844d00ebce9f354394468a39deb7e71a6b75227914d43ccd3fc2e9c5b01328`。这里测量正常退出与持久化。故障模型见[日志与断电验证](journal-performance.md)。

## 复现

从仓库根目录用 Bash 执行。准备与 [VM 基准](vm-bench.md)相同的离线依赖、三架构固件和 Alpine 夹具。确认临时目录有空间并按宿主可用逻辑 CPU 调整亲和性。构建目录和签名输入不同会影响产物摘要。保留本地原始记录用于核验，避免公开串口、宿主路径和测试凭据。

```bash
set -euo pipefail
D=$(mktemp -d "$PWD/target/ext4-bench.XXXXXX")
base=038017659ffa5406121b6ab4e8a37c7eaf8d5183
trial=ba79937b50fdfb5e0cf8f61a23de75d34dccc54e
mkdir "$D/src"
git archive "$base" | tar -x -C "$D/src"
mkdir -p "$D/src/target/host"
for f in keys llgo tools; do ln -s "$PWD/target/host/$f" "$D/src/target/host/$f"; done
export CARGO_NET_OFFLINE=true GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
export GLENDA_LLGO_REV=$(cat target/host/llgo/revision)
export GLENDA_BUILD_JOBS=3 CARGO_BUILD_JOBS=3 GOMAXPROCS=4
for v in base trial; do
    for f in services/fs/ext4/guest/{alloc,write}.go; do
        git show "${!v}:$f" > "$D/src/$f"
    done
    (cd "$D/src" && cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine)
    cp -a "$D/src/target/image/glenda-alpine/release/universal" "$D/$v"
done
python3 -B tools/alpine/fixtures.py --offline aarch64 riscv64 x86_64
python3 -B tests/selfhost/test_ext4.py
go test -race ./services/fs/ext4/...
go test -count=1 ./tests/guestjournal
taskset -c 27 go test -run '^$' -bench BenchmarkAllocateWriteTruncate \
    -benchtime=5x -count=3 ./services/fs/ext4/guest
for mode in overwrite cycle; do
    flags=()
    if [[ $mode == overwrite ]]; then flags=(--overwrite); fi
    for arch in aarch64 riscv64 x86_64; do
        for v in trial base; do
            TMPDIR=/tmp taskset -c 30 python3 -B tests/selfhost/ext4.py run "$arch" \
                --image "$D/$v" --disk "target/alpine/$arch/system.ext4" \
                --output "$D/$mode-$v-$arch" "${flags[@]}"
        done
        python3 -B tests/selfhost/ext4.py compare "$D/$mode-base-$arch" \
            "$D/$mode-trial-$arch" --images "$D/base" "$D/trial" > "$D/$mode-$arch.json"
    done
done
```

`compare` 可以单独重放保存的记录。提供 `--images` 时另外验证两份介质目录及模块差异。回放时临时根盘已经被删除，使用本地保存的磁盘检查结果。复核介质本身的持久性需要重新运行 `run`。宿主 Go 微基准只涵盖分配、写入和释放，不含服务调用、JBD2 或虚拟设备开销。

## 大块复制与编译器装载

在 `e6889a0` 上单独替换 [region.copyFrom](../../services/fs/ext4/guest/alloc.go)。这组实验与上面的分配器比较使用不同的基线。LLGo 构建的 ARM64 服务原先在对齐路径中每轮移动一个机器字。现在，源和目标均按 8 字节对齐、互不重叠且至少有 256 字节时，每轮复制 8 个 64 位字。末尾不足 64 字节及其他请求继续使用 Go `copy`。三架构服务反汇编中该循环均使用整数寄存器。没有增加跨请求缓存或更改授权、页权限、CoW、脏位、提交和同步规则。

[边界测试](../../services/fs/ext4/guest/bulk_test.go)用 21 种长度和 10 种偏移组合，将包含两端保护字节的整个缓冲区与 `copy` 对照。每次重新初始化，覆盖相邻、双向重叠、非对齐、256 字节门槛、页边界、64 KiB 以及 4 MiB 加 3 字节。宿主 `go test -race -count=1 ./services/fs/ext4/...` 通过。另运行 `go test -count=1 -skip '^TestBuildVolumes$' ./tests/guestjournal`，包括日志重放和断电测试，本轮未新建 4、6、8 GiB 几何测试卷。

### 三架构读写

[脱敏样本](ext4-copy-results.json)记录了介质、探针和串口摘要、每轮原始耗时与编译产物摘要。A 为对照，B 为改动。QEMU 11.2.0 TCG，单 vCPU，宿主亲和性 CPU 32。每架构 2 GiB RAM、256 MiB 根盘，按 AB、BA 各做一对无插桩引导，各对仅 ext4 服务模块不同。每次引导的 64 KiB 读、写各测 5 轮，每轮 128 次。JSON 的 `micro` 中各架构的 `boots` 数组保存读写整轮纳秒数，先取每次引导的中位数除以 128，再取同版两次引导的中位数。`median_ns_per_op_ABBA` 保存 13 项负载各次引导的每操作中位纳秒数。下表为每次操作的微秒数，箭头为 A → B。最后一列是 13 项负载的加速比几何平均。

| 架构 | pread | pwrite | fork_exec_wait | fdatasync 4 KiB | 几何平均 |
|---|---:|---:|---:|---:|---:|
| ARM64 | 214.15 → 187.53 | 290.12 → 263.35 | 25501.99 → 26062.12 | 2648.29 → 2604.18 | 1.0171× |
| RV64 | 108.96 → 99.59 | 176.83 → 168.56 | 25383.99 → 24443.61 | 2348.92 → 2408.35 | 1.0127× |
| AMD64 | 161.83 → 151.94 | 235.95 → 231.77 | 26138.21 → 26210.39 | 2429.09 → 2476.04 | 1.0027× |

两轮中三种架构的读写耗时都降低。其他负载存在退化，例如 ARM64 的 fork_exec_wait 增加 2.2%，RV64 的 fdatasync 增加 2.5%，AMD64 的 fstat 增加 2.8%。两对样本不足以说明小幅变化具有统计显著性。

### ARM64 的大库映射与真实 clang 命令

另建一对两侧均带同样计时点的 ARM64 介质。在 Linux persona 的文件 mmap 中用 `p.now()` 围住建图、每次 `files(18)` 读取、`core(4)` 复制到用户页和最终 `core(3)` 设权。映射完成后输出计时，仅记录至少 1 MiB 的文件映射。另在 exec 中记录参数、ELF、栈和提交阶段。计时有额外开销。下面的结果不能直接和无插桩引导混合。

先在 2 GiB 来宾的私有小卷上截取 `libLLVM.so.23.1` 开头 64 MiB，SHA256 为 `af6ecc071f4721716c4ff0fc6e0a200bdba8b725525b66f2ec894e9c43430f6b`。每轮依次做只读、RX、RW 转 RX 三种私有映射，核对每页首尾字节的累积摘要后解除映射，循环五轮。两对引导中 RX mmap 中位耗时分别为 156.13 → 130.19 和 152.26 → 131.19 毫秒，读取段为 54.35 → 30.33 和 53.93 → 31.57 毫秒。每次引导后私有卷通过 `e2fsck -fn`。JSON 的 `llvm_rx` 保留各轮 RX 结果。

随后在 10 GiB 来宾上用同一份 4 GiB 工具链根盘，四次分别以 `snapshot=on` 启动。6 和 8 GiB 配置在启动时拒绝此卷，未产生编译样本。无盘诊断显示 8 GiB 配置最大的连续授权只有 4294860800 字节。所有成功启动在 `/tmp` 写入 `int main(void){return 0;}` 加换行，按表中顺序执行，逐条核对退出码。四次产生的 `cc.o` 和 `cc` 各自 SHA256 完全相同，原盘在每次启动前后摘要不变，两对启动后均通过只读 `e2fsck -fn`。快照退出即丢弃，未检查快照内的崩溃恢复。

表中每格为 **宿主相邻命令输入间隔 / 来宾读取大库累计耗时**，单位毫秒，按实际引导顺序排列。输入间隔包含串口及 shell 提示符等待。读取仅累计大于 64 MiB 的偏移零私有 RX 映射，包括编译器和链接器子进程。JSON 的 `clang` 中每个 `rows` 对应 `clang_commands`，首列为间隔毫秒，其余各列为来宾纳秒，列名见 `clang_fields`。

| 命令 | A1 | B1 | B2 | A2 |
|---|---:|---:|---:|---:|
| clang --version 首次 | 5844 / 299 | 2523 / 218 | 2323 / 224 | 2813 / 275 |
| clang --version 再次 | 2025 / 231 | 2039 / 137 | 2158 / 138 | 2127 / 256 |
| ld.lld --version | 1397 / 148 | 1297 / 87 | 2738 / 88 | 1457 / 149 |
| clang -c cc.c -o cc.o | 4001 / 230 | 2593 / 140 | 3229 / 142 | 3144 / 261 |
| clang -fuse-ld=lld cc.c -o cc 并运行产物 | 9143 / 630 | 7701 / 378 | 7909 / 398 | 8033 / 663 |

每对大库读取耗时都下降，命令总时间受其他阶段影响。A1 首次启动时，仅将两个库写入用户页就耗时 4340 毫秒，A2 为 1180 毫秒。B2 的 lld 总时间比 A2 高 88%，编译单个目标文件也高 2.7%。宿主同时运行其他任务。该实验不足以推断完整 Linux 构建、裸机或 KVM 的端到端加速。

### 重做无插桩对照

按上文复现章节准备离线依赖及三架构 Alpine 夹具。以下命令在新的目录中重用依赖，两侧使用同一构建路径。补齐注释和测试后，在同一目录重建试验版得到的通用镜像与受测镜像逐字节相同。原始串口与本机启动路径留在本地，公开的 JSON 可用于复算统计量，不能代替完整串口验收。

```bash
set -euo pipefail
D=$(mktemp -d "$PWD/target/ext4-copy.XXXXXX")
mkdir "$D/src"
git archive e6889a0aee0afd95ce31f3e70ed191cbcac0f2bb | tar -x -C "$D/src"
mkdir -p "$D/src/target/host"
for f in keys llgo tools; do ln -s "$PWD/target/host/$f" "$D/src/target/host/$f"; done
export CARGO_NET_OFFLINE=true GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
export GLENDA_LLGO_REV=$(cat target/host/llgo/revision)
export GLENDA_BUILD_JOBS=3 CARGO_BUILD_JOBS=3 GOMAXPROCS=4
for v in before after; do
    if [[ $v == after ]]; then
        cp services/fs/ext4/guest/alloc.go "$D/src/services/fs/ext4/guest/"
    fi
    (cd "$D/src" && cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine)
    cp -a "$D/src/target/image/glenda-alpine/release/universal" "$D/$v"
done
taskset -c 32 python3 -B tests/bench/compare.py --repetitions 2 \
    --before "$D/before" --after "$D/after" --output "$D/pairs" aarch64 riscv64 x86_64
python3 -B tests/bench/replay.py "$D/pairs" --before "$D/before" --after "$D/after"
```
