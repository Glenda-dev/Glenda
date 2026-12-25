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
