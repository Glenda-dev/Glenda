# 文件服务原生微基准

## 范围和复现

这组数据衡量宿主 Go 编译的来宾服务代码。两个架构名称分别选择对应的 Alpine 根盘与系统调用 ABI，所有测量都在同一台 x86-64 宿主上进行。结果不包含目标 CPU 执行、QEMU、特权切换、磁盘传输或持久化开销，不能直接换算成来宾启动时间或磁盘吞吐量。

从仓库根目录运行，需预先准备 `target/alpine/{riscv64,aarch64}/base.ext4`。输入来自 Alpine 3.25.1 Mini，基准只修改进程内的独立副本。缺少对应镜像时该组会跳过，须核对两组输出是否完整。

```sh
go version
uname -srmo
lscpu
go test ./tests/guestfiles -run '^$' -bench 'BenchmarkServices/riscv64' -benchtime=200ms -count=3 -benchmem -cpu=1
go test ./tests/guestfiles -run '^$' -bench 'BenchmarkServices' -benchtime=200ms -count=3 -benchmem -cpu=1
```

第一条基准命令在优化前执行，只采集了 RV64 输入。第二条在优化后执行，覆盖两种输入。当前源码运行这两条命令都会使用当前实现。未保留基线版本的独立提交。运行环境为 Linux 7.0.14-15-pve x86_64、Intel Xeon E5-2696 v3 @ 2.30GHz、Go 1.27.5-X:nodwarf5 linux/amd64，单个 Go 逻辑处理器。每项独立测量三次，每次目标时长 200 毫秒，表中列出中位数。宿主未独占，微小差别不足以说明两份根盘之间存在性能差异。

## 开发早期测量

单位为纳秒每次操作。所有样本均为 **0 B/op、0 allocs/op**。每项的准备阶段都在计时区间外，包括镜像读取、打开文件及为覆盖写分配初始数据块。

| 操作 | RV64 优化前 | RV64 优化后 | ARM64 优化后 |
| --- | ---: | ---: | ---: |
| LookupSymlink | 285936 | 19046 | 19035 |
| Read64KiB | 60232 | 11968 | 11973 |
| Overwrite64KiB | 222663 | 22855 | 22937 |
| Readdir | 59549 | 4233 | 4242 |
| PipeRoundTrip4KiB | 9012 | 1026 | 1027 |
| DupSeekClose | 824.70 | 44.38 | 44.38 |
| DirtyAdmission | 94546 | 94334 | 94295 |

- LookupSymlink 通过文件描述符服务和 VFS 跟随 `/bin/sh`，返回 BusyBox 的元数据。目录、inode 与组描述符校验仍会执行。
- Read64KiB 在 BusyBox 前 512 KiB 内按顺序循环读取，Overwrite64KiB 反复覆盖已分配的 64 KiB。两项都走 ext4 服务，使用内存盘。
- Readdir 每次取一个目录项并查询共享目录游标，到达预设偏移后回到开头。
- PipeRoundTrip4KiB 包括写入及读回同一份数据。DupSeekClose 完成一次复制、查询共享偏移和关闭。
- DirtyAdmission 单独调用存储服务操作 3，位图有七个已置位的块，未达到提交阈值。两批数据均采自存储服务单独优化高水位判断之前。当时每次检查都扫描 65536 个块，约耗时 94 微秒。其余项目不包含这次扫描。

本次改动将 ext4 校验从逐位计算改为一次处理八个字节的 CRC32C 查表算法，沿用相同多项式与校验范围。路径遍历复用单分量查找返回的元数据。对齐的文件和管道缓冲区按块复制，跨管道环形缓冲区末端时分段处理。未持有记录锁的进程关闭描述符时跳过锁表扫描。

正确性检查独立于计时，覆盖 Alpine 实盘内容、目录校验、权限、文件描述符共享、管道回绕、重命名、孤儿 inode 恢复与文件系统一致性。

```sh
go test ./tests/guestvfs ./tests/guestfiles ./tests/guestext4
go test -tags glendaguest ./tests/guestfiles
```

## 存储服务后续测量

同一宿主和镜像，保持七个已置位的非零块，单独复测操作 3。

```sh
go test ./tests/guestfiles -run '^$' -bench 'BenchmarkServices/.*/.*Admission' -benchtime=200ms -count=3 -benchmem -cpu=1
```

| 操作 | RV64 输入，ns/op | ARM64 输入，ns/op |
| --- | ---: | ---: |
| DirtyAdmission，按字扫描完整位图 | 1166 | 1166 |
| CountedAdmission，传入已授权的脏块计数器 | 9.357 | 9.356 |

这些数字是三次测量的中位数，两条路径均为 0 B/op、0 allocs/op。CountedAdmission 经存储服务的公开入口传入私有控制页、磁盘、位图与计数器，计数初始化在计时区间外。DirtyAdmission 通过宿主包装函数调用同一分发逻辑且不提供计数器。此处只测低于提交阈值的准入检查。真正持久化前仍会核对完整位图，本表不测计数维护、写盘或刷盘。

## 热目录的完整性检查

未启用硬件 CRC32C 时，早期宿主 CPU 采样显示跟随 `/bin/sh` 时约八成时间花在软件 CRC 上。一个路径在很短的时间内会反复访问同一批目录块。[ext4 服务](../../services/fs/ext4/guest/read.go)在初版保留两个已验证的普通目录叶块副本，合计 8,248 字节静态状态。每次都检查目录尾部格式和种子。只有卷映射、块位置、种子及 **全部 4096 字节** 相等时才能复用上一次验证。其余情况完整计算 CRC，验证成功才批量复制。重新挂载时清空副本。索引目录、只有 4 字节对齐的窗口和硬件 CRC 路径不使用该优化。这个实现依赖单实例、串行的卷访问。

[回归测试](../../services/fs/ext4/guest/leaf_test.go)分别翻转每个字节再修复，改变 inode generation、修改并重新封存目录、切换内存映射，并检查 HTree 与对齐回退。用 [DirectoryCRC 微基准](../../services/fs/ext4/guest/leaf_bench_test.go) 单独检查无复用场景，宿主 CPU 47，每组五轮、每轮 250 ms。以下为单块验证的中位数，单位 ns。不包含目录遍历。

| 工作集 | 每次重算 | 逐字复制实验 | 最终批量复制 |
| --- | ---: | ---: | ---: |
| 重复读同一块 | 3290 | 387.3 | 383.6 |
| 两块交替 | 3305 | 388.5 | 383.0 |
| 三块循环 | 3293 | 3663 | 3348 |
| 顺序遍历 128 块 | 3290 | 3628 | 3352 |

前两种输入减少约 88% 的检查开销。后两种均不能复用快照，批量复制的额外耗时为 1.7% 和 1.9%。前两列交替测量，最后一列另行测量。三组均为零分配。材料在本机 `target/leaf-compare/`。

再用两次相同目录的发布构建核对来宾。两个镜像的内核、加载器、服务绑定和其他 23 个模块逐字节一致。固定宿主 CPU 37，按 AB、BA、AB 串行启动 RV64，其他核有并行工作。每次开机跟随链接统计 BusyBox 文件元数据，每轮 120 次，共五轮。每次开机取中位数，再取三次开机的中位数，每次操作从 **224.21 μs**（218.72–232.64）降至 **180.59 μs**（176.73–181.29），减少 19.5%。最终镜像内 ext4 模块与这个实验的候选模块摘要一致。全体工作负载的几何平均比值为 1.019，单项变化包含模拟器和宿主波动。

```sh
go test ./services/fs/ext4/guest -run TestLeafSnapshot -bench DirectoryCRC -benchmem -cpu 1 -benchtime 250ms -count 5
taskset -c 37 python3 -B tests/bench/compare.py \
  --before target/fs-no-cache --after target/fs-bulk-image \
  --output target/bench/fs-repeat --repetitions 3 riscv64
```

第二条命令依赖本机保留的两个独立镜像。原始记录在 `target/bench/fs-bulk/`。带硬件加速的 ARM64 不从该快照路径获益。两种架构的当前结果见[宿主汇总](host-bench.md)和[整机对照](guest-bench.md)。

## 多级目录查找

将上述两个快照扩为八个，轮转覆盖。每次命中仍逐字比对完整块，沿用卷、物理块位置和校验种子的检查。目录内容改变时重新计算 CRC。只缓存校验过的块内容，仍逐次查找名称、查询 inode 和检查调用者权限。ext4 服务的静态状态由 8,248 增至 32,968 字节，增加 24,720 字节。三架构 ext4 模块文件从 195,992 增至 196,304 字节。目录查询不引入新写事务。

宿主 CPU 26 上，沿用上文的 DirectoryCRC 参数，各五轮。两槽和八槽每次校验的中位耗时分别为单块 386.4 和 385.0 ns，双块 386.2 和 386.7 ns，三块 3476 和 389.5 ns，顺序 128 块 3378 和 3437 ns。三块轮转可以复用快照，长序列慢了 1.7%。各组每次堆分配都是零。单测还验证了超过容量后按轮转次序替换槽位、逐槽损坏和修复、挂载清空。

### 路径复测

以 [128 KiB 版内核](vm-bench.md) 的隔离镜像为 A，在同一目录仅替换 [read.go](../../services/fs/ext4/guest/read.go) 构建 B。内核、三份 EFI、绑定表与其他 23 个模块逐字节一致。固定宿主 CPU 30，QEMU 11.2.0 TCG 单核，2 GiB 内存，tmpfs 上的独立 256 MiB Alpine 卷。每架构先 A 后 B，再 B 后 A，串行共 12 次启动。每次启动每项先预热一次，再测五轮，每轮 120 次。共 36,000 次计时操作。下表每格为两轮各自的每操作中位微秒，箭头从 A 指向 B。

[来宾探针](../../tests/selfhost/path.c)检查跟随 /bin/sh 的 stat、对 /usr/lib/libapk.so.3.0.0 的 stat 和 openat 加 close、在 /usr/lib 和 /usr/lib/engines-3 下查找缺失文件并检查 ENOENT。计时结束后先创建仅属主可进入的目录并预热查找，子进程降权为 UID 1234 后必须在 stat 和 open 得到 EACCES。父进程再删除并重建同名文件，核对不存在时的错误和新大小、权限。每次正常关机后运行 e2fsck -fn。

| 架构与轮次 | stat /bin/sh | stat 库 | 缺失 | openat 加 close | 深层缺失 |
| --- | ---: | ---: | ---: | ---: | ---: |
| RV64 AB | 189.62 → 201.43 | 178.43 → 147.98 | 143.64 → 109.61 | 194.85 → 173.84 | 170.33 → 124.77 |
| RV64 BA | 201.20 → 192.16 | 184.31 → 140.96 | 150.66 → 106.56 | 202.10 → 157.44 | 177.40 → 121.64 |
| AMD64 AB | 233.47 → 236.90 | 242.78 → 204.17 | 199.49 → 157.94 | 296.31 → 257.04 | 226.87 → 173.24 |
| AMD64 BA | 256.12 → 237.93 | 259.25 → 209.08 | 212.24 → 162.35 | 313.18 → 262.31 | 240.94 → 176.00 |
| ARM64 AB | 270.48 → 280.00 | 219.25 → 222.00 | 185.46 → 187.54 | 283.25 → 288.00 | 213.57 → 213.07 |
| ARM64 BA | 275.47 → 271.16 | 226.02 → 221.21 | 188.64 → 187.20 | 291.38 → 284.85 | 214.33 → 213.27 |

RV64 和 AMD64 在两轮的库 stat、openat 加 close 以及两个缺失文件查找中均有收益。AMD64 浅路径首轮慢了 1.5%，第二轮快了 7.1%。RV64 浅路径也从慢 6.2% 变为快 4.5%。ARM64 使用硬件 CRC 时绕过快照，这组各项变化在 −2.2% 至 +3.5% 之间。

[各轮累计纳秒、程序、镜像与串口摘要](directory-results.json)中，final 和 paired 依次表示 AB 和 BA，每轮按 A、B 列出。初筛使用没有权限和重建检查的开发探针，另测两轮。AMD64 浅路径从 238.82 到 257.01 µs、239.02 到 241.98 µs，分别慢 7.6% 和 1.2%。这些数据与正式复测分开，旧程序在正式回放中会因二进制不匹配被拒绝。小样本受宿主并行任务影响，不能据此推断完整编译耗时。

### 复现

按 [门槛比较](vm-bench.md) 的脚本构建 128 KiB 版后，在原构建目录恢复该版 vm.rs，替换 read.go 并重建。D 指该脚本的目录，工作树的 read.go 需为八槽版。串口回放使用相同的编译器和 Alpine sysroot 重建探针，核对二进制、架构、镜像、串口摘要、命令退出标记、完整样本与回收状态。回放不重新执行 e2fsck。

```bash
set -euo pipefail
git show 0380176:kernel/arch/src/vm.rs |
    sed 's/if bytes < BIG {/if bytes < 128 * 1024 {/' >"$D/src/kernel/arch/src/vm.rs"
cp services/fs/ext4/guest/read.go "$D/src/services/fs/ext4/guest/"
(cd "$D/src" && taskset -c 24-26 cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine)
cp -a "$D/src/target/image/glenda-alpine/release/universal" "$D/eight"
T=$(mktemp -d /tmp/glenda-dir.XXXXXX)
for round in final paired; do
    order="128 eight"
    if [[ $round == paired ]]; then order="eight 128"; fi
    for a in riscv64 x86_64 aarch64; do
        for v in $order; do
            args=("$a" --image "$D/$v" --output "$T/$round/$a-$v")
            taskset -c 30 python3 -B tests/selfhost/path.py "${args[@]}"
            python3 -B tests/selfhost/path.py "${args[@]}" --replay
        done
    done
done
```

## 目录快照分组比较

保留 `b7b50b5` 的逐字比较（A）。[试验补丁](../../tests/selfhost/variants/leaf-quad.patch)（C）每次取四对 64 位字，分别异或后按位或，128 组全部相等才命中。仍比较完整的 4096 字节，任何差异都回到原有 CRC 校验。测试覆盖两处相同位同时翻转、快照尾部过期和重新挂载。RV64 和 AMD64 的 LLGo 产物每组仍有四次条件比较。

### 宿主与来宾

宿主 AMD64 原生 Go 1.27.5 在 CPU 43 上按 A C C A 运行 DirectoryCRC，每次三轮，每轮 100 ms。各版合并六轮后取中位数，单位为 ns/次。单块 387.15 → 320.80，双块 386.75 → 324.80，三块轮转 391.80 → 328.75，九块淘汰 3432 → 3430，顺序 128 块 3425.50 → 3452。前三项快了 16.0% 至 17.1%。这项测试只计块校验。

来宾沿用上文的五项路径操作和权限、重建检查。两版的 72 个服务模块中只有三个 ext4 模块改变，三份内核、三份 EFI 和绑定表相同。固定宿主 CPU 43，QEMU 11.2.0 TCG 单核、2 GiB 内存，每次使用独立的 Alpine 3.25.1 卷。依次测 RV64、AMD64、ARM64，各串行执行两组 A C C A。每次启动每项预热一次，再取五个样本，每个样本累计 120 次操作。共 24 次启动、600 个计时样本、72,000 次操作。各次关机后均通过 `e2fsck -fn` 和串口回放。

每格为 A → C 的 µs/次。每次启动先取五个累计纳秒数的中位数，除以 120,000，再按架构和版本取四次启动的中位数。

| 架构 | stat /bin/sh | stat 库 | 缺失 | openat 加 close | 深层缺失 |
| --- | ---: | ---: | ---: | ---: | ---: |
| RV64 | 185.75 → 198.31 | 135.18 → 141.61 | 99.89 → 105.68 | 148.74 → 158.05 | 114.01 → 121.26 |
| AMD64 | 228.72 → 228.42 | 195.68 → 194.84 | 153.06 → 152.22 | 253.24 → 250.30 | 166.96 → 165.44 |
| ARM64 | 277.51 → 271.89 | 223.25 → 219.70 | 187.20 → 187.48 | 292.56 → 290.46 | 212.96 → 214.94 |

RV64 各项都有四对相邻启动中的三对变快，但按版本汇总却慢了 4.75% 至 6.76%。基线各项的极差占中位数的 25.70% 至 33.62%。AMD64 快了 0.13% 至 1.16%。作为对照，ARM64 在硬件 CRC 可用时绕过快照，各项变化仍有 −2.03% 至 +0.93%。本次测量无法确认分组比较能稳定缩短来宾路径操作耗时。

[原始计时与 SHA-256](leaf-compare.json) 按启动顺序保存。宿主 `ns_per_op` 为每次操作纳秒数，来宾 `total_ns` 为每个样本的累计纳秒数。`replay_sha256` 对应下文独立回放输出的完整 JSON 字节（含末尾换行）。每次都核对初次运行的 JSON 和独立回放结果，排除 debugfs 的输出前缀。回放重建探针并检查串口记录，不重新运行文件系统检查。重新构建和启动会改变部分摘要。

### 复现实验

在仓库根目录执行 Bash，需有基线提交、离线工具链、签名密钥、固件和[三架构 Alpine 夹具](alpine.md)。两版介质共用构建目录，所有测试输出留在私有临时目录。

```bash
set -euo pipefail
umask 077
D=$(mktemp -d "$PWD/target/leaf-compare.XXXXXX")
P="$PWD/tests/selfhost/variants/leaf-quad.patch"
base=b7b50b5aadebe64c69b9a794e846cd69b523bb31
for v in A C; do
    git init -q "$D/$v"
    git archive "$base" | tar -x -C "$D/$v"
done
git -C "$D/C" apply --unidiff-zero "$P"
for v in A C; do (cd "$D/$v" && go test -count=1 ./services/fs/ext4/...); done
for v in A C C A; do
    (cd "$D/$v" && GOMAXPROCS=1 taskset -c 43 go test ./services/fs/ext4/guest \
        -run '^$' -bench '^BenchmarkDirectoryCRC$' -count=3 -benchtime=100ms)
done
mkdir -p "$D/A/target/host"
for f in keys llgo tools; do ln -s "$PWD/target/host/$f" "$D/A/target/host/$f"; done
export GLENDA_X86_HOST="$PWD/target/x86-host/usr"
ln -s "$PWD/target/x86-host" "$D/A/target/x86-host"
cp -ar --reflink=auto target/alpine "$D/A/target/"
export GLENDA_LLGO_REV=36993b18d86e4b77221249972831fdeec2773038
export CARGO_NET_OFFLINE=true CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 GLENDA_BUILD_JOBS=2
export GOMAXPROCS=2 GOMEMLIMIT=720MiB GOFLAGS=-p=1 GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
cd "$D/A"
for v in A C; do
    if [[ $v == C ]]; then git apply --unidiff-zero "$P"; fi
    cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine
    cp -a target/image/glenda-alpine/release/universal "$D/media-$v"
    cp -a target/bin "$D/media-$v/"
done
for a in riscv64 x86_64 aarch64; do
    i=0
    for v in A C C A A C C A; do
        ((++i))
        out="$D/$a-$i-$v"
        args=("$a" --image "$D/media-$v" --output "$out")
        taskset -c 43 python3 -B tests/selfhost/path.py "${args[@]}" >"$out.raw"
        taskset -c 43 python3 -B tests/selfhost/path.py "${args[@]}" --replay >"$out.json"
        sed -n '/^{$/,$p' "$out.raw" | cmp - "$out.json"
        sha256sum "$out.json"
    done
done
```

## tmpfs 目录项查找

[UnixFiles](../../services/unix/unix-files/guest/tmpfs.go) 原先从第 4 槽起依次检查目录项。找不到名字时要读完 2044 个槽。新布局用 2048 个桶和两组前后索引组成双向链，每组 2048 个 uint16。桶索引按父目录和名字计算，每次匹配仍核对父目录、名字长度和全部字节。链保存目录项槽号，找到后再解析硬链接、读取实时元数据。没有缓存权限判断、查找失败结果或路径解析结果。

目录项改名先脱离旧链，覆盖目标先删除旧目标。最后一个名字被删除时，仍打开的节点只保留数据和引用。卸载时清理相应卷的目录项，其他卷继续使用同一槽表。空槽分配仍按原顺序扫描，枚举 cookie、数据页分配和文件描述符寿命不变。服务串行处理请求，索引也在这一边界内更新。仅适用于随服务启动而清零的易失卷。

固定开销为 12,288 字节，恰好三个 4 KiB 页。64 位布局从 16,326,080 字节增至 16,338,368 字节，仍在原 16 MiB 授权内，余量 438,848 字节，3800 个数据页和 2044 个可用槽均保留。名字最长 255 字节。最坏情况下全部槽落在同一个桶，查找仍可能遍历 2044 项。移除已知槽通过前后索引直接改链，不必重新扫描桶。该设计没有引入新的调度优先级，无法保证不同来宾进程的公平调度或对抗性碰撞下的常数时间。

### 配对试验

从 `cd8c809` 在一个隔离目录构建 A，再仅替换 UnixFiles 的 `tmpfs.go` 构建 B。A 和原 G28 的 24 个服务模块及绑定表完全一致，内核和 EFI 字节不同，因此以下对照均用同目录重建的 A。A、B 之间的内核、三份 EFI、绑定表和其余 23 个服务模块逐字节一致。只有 `m0000017.fat` 从 322224 字节变为 324144 字节。引导索引和整盘摘要随模块更新。

[动态 musl 探针](../../tests/selfhost/tmpfs.c) 在来宾内用 CLOCK_MONOTONIC 计时。稀疏阶段在 /run/meta 中只有 first，随后创建 file0000 至 file1023 共 1024 个空文件。稀疏 stat 使用绝对路径。密集 fstatat 和 openat 使用已打开的目录。分散命中轮流以 541 为步长在 1024 个预先格式化的名字中选取，避免只测最后一个槽。每次启动每项预热一次，记录五组各 120 次。共 72,000 次计时操作，部分操作由多个系统调用组成。创建删除包含 openat、close、unlinkat。改名往返包含两次 renameat。ext4 控制项对 /usr/lib/libapk.so.3.0.0 执行 stat。

单核 TCG，2 GiB 来宾内存，宿主 CPU 30，每次从 256 MiB 只读基线复制独立可写卷到宿主 tmpfs，程序写入副本。每架构顺序 A1、B1、B2、A2，共 12 次启动。每次均通过权限与生命周期检查并关机，对私有卷执行 e2fsck -fn。以下按五组中位数计算每次操作的耗时变化 `100 × (B / A − 1)`，每格依次列 AB、BA 两对。负值表示更快。只有两对样本，同宿主另有构建与测试，不能据此推断统计显著性、硬件吞吐或完整编译的加速倍数。

| 来宾操作 | AMD64 | RV64 | ARM64 |
| --- | ---: | ---: | ---: |
| ext4 对照 | -1.0% / +1.7% | -3.6% / +1.8% | -2.1% / +2.1% |
| 稀疏首个命中 | +1.6% / +6.3% | -6.6% / +8.0% | -1.2% / +4.8% |
| 稀疏缺失 | -46.4% / -43.8% | -48.2% / -46.5% | -54.4% / -53.1% |
| 稀疏创建删除 | -32.5% / -26.3% | -43.5% / -40.0% | -37.2% / -36.7% |
| 密集末项命中 | -53.2% / -49.7% | -67.0% / -65.5% | -57.6% / -57.9% |
| 密集缺失 | -69.6% / -68.6% | -84.8% / -84.7% | -74.4% / -74.3% |
| 密集末项打开关闭 | -46.5% / -46.4% | -70.4% / -71.5% | -51.3% / -50.9% |
| 密集创建删除 | -32.8% / -32.8% | -43.9% / -41.2% | -37.3% / -36.6% |
| 密集改名往返 | -66.9% / -66.3% | -75.4% / -75.0% | -71.2% / -73.7% |
| 密集分散命中 | -39.2% / -26.8% | -54.3% / -52.8% | -44.5% / -44.3% |

六对测量中，密集目录的分散命中耗时下降 26.8% 至 54.3%，密集缺失下降 68.6% 至 84.8%，稀疏创建删除也下降 26.3% 至 43.5%。这些收益与避免全表扫描的预期一致。稀疏目录的首个命中本来只需检查很少几个节点，额外的哈希计算可能得不偿失。AMD64 的该项两次分别慢了 1.6% 和 6.3%，RV64 与 ARM64 均有一快一慢。ext4 对照变化介于 −3.6% 和 +2.1% 之间。

[脱敏记录](tmpfs-results.json)保留各次启动的累计纳秒、镜像、程序、串口及文件系统检查摘要。先行 AMD64 筛选未含分散命中，单独记录在 pilot 中（仅前九项），不纳入配对结果。

### 复验命令

以两个构建目录的完整通用镜像为输入，A 和 B 均须包含 glenda.img 与 boot.index。在安装了探针 sysroot 和基线卷的源码树中运行。

```bash
set -eu
go test -count=1 ./services/unix/unix-files/guest
out=$(mktemp -d)
for arch in x86_64 riscv64 aarch64; do
    for run in A1 B1 B2 A2; do
        case "$run" in A*) image="$A" ;; B*) image="$B" ;; esac
        dir="$out/$arch-$run"
        taskset -c 30 python3 -B tests/selfhost/path.py "$arch" --tmpfs --image "$image" --output "$dir"
        python3 -B tests/selfhost/path.py "$arch" --tmpfs --image "$image" --output "$dir" --replay
    done
done
```

[宿主测试](../../services/unix/unix-files/guest/tmpfs_test.go)强制 2044 个合法名字同桶，核对整条链和删除头、中、尾后的槽位复用，覆盖 255 字节名字、目录替换、硬链接、跨卷拒绝及卸载清理。来宾在计时后用降权子进程确认 stat 和 open 都返回 EACCES，检查 unlink 后 ENOENT、同名重建、硬链接替换和打开的旧 inode 仍在。回放同时校验程序、镜像、串口摘要、唯一的测试命令、关机、检查日志和卷摘要。已验证交叉镜像、其他负载、旧探针、篡改检查日志、少样本、混入其他标记、缺失最终检查标记均被拒绝。
