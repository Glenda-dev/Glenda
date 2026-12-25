# 大范围内存映射与来宾原生 Rust 编译

在单核 QEMU 11.2.0 TCG 来宾中，将同一段 4 MiB 文件数据连续映射为私有 RX 共 32 次，三架构的映射中位耗时下降 83.7% 至 88.5%。ARM64 编译、链接并运行一个 Rust 单文件程序的中位耗时从 13.447 秒降至 10.672 秒，下降 20.6%。解除文件映射每批增加 8 至 10 毫秒。

## 比较条件

对照源码为 `d87b00f2dd0c3126b5d8be7a33991435466c894b`，试验版仅替换 [vm.rs](../../kernel/arch/src/vm.rs)，取自 `038017659ffa5406121b6ab4e8a37c7eaf8d5183`。两个版本用同一路径构建，三份 EFI 程序、24 个服务模块和绑定表逐字节一致。两张通用启动盘的 SHA-256 如下。

- 对照 `68fe264471469658c83d59e262db0501daddb7289021bd00018c1145dadd7bc4`
- 试验 `3d63af293f0f03e8c0e5f0c599ab3a0e7996137e19edbd1aeee6e86451c3bf53`

试验版在至少 2 MiB 的权限变更和解除映射中先分离用户页表，批量修改内核别名权限，在返回前统一刷新地址转换缓存。只有最后一个引用释放时才恢复可写的空闲页别名。固定零页保持只读。整页覆盖私有 CoW 页时，在安装新映射前直接写满新页。共享页仍走原有脏页跟踪。权限变更还省去一次中间清空页表项。下表衡量这些改动的合计影响。

ARM64、RV64、AMD64 的机器与 CPU 配置依次为 virt/cortex-a72、virt/rv64、q35/max，均为一个 vCPU。每个程序每架构每版本只启动一次，在同次开机内重复采样。先跑早期基线，再跑试验版，最后跑同路径对照。早期基线使用相同服务模块但 EFI 二进制不同，单列以检查波动。宿主机同时运行其他任务。未做随机交错或统计显著性检验，结果不能直接外推到物理机、KVM 或整个工具链自举。

## 映射样本

[计时程序](../../tests/selfhost/map.c)在 2 GiB 内存和 256 MiB Alpine 私有卷上运行，固定宿主 CPU 30。每轮重复 32 次，每次操作 4 MiB。各列为三轮来宾 CLOCK_MONOTONIC 累计毫秒，按轮次排列，累加后截去不足一毫秒的部分。每轮读取同一文件的同一段。匿名 RW 映射后先后两次 pread，随后改为 RX 并解除映射。再直接以私有 RX 映射该文件。每页首字节检查位于文件映射和第二次解除映射的计时区间之外。

| 架构 | 版本 | 匿名 RW | 首读 | 再读 | 改 RX | 解除匿名 | 文件 RX | 解除文件 |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| aarch64 | 早期 | 11/11/10 | 1004/1029/1025 | 202/205/201 | 800/806/804 | 17/17/17 | 1958/1979/1982 | 16/17/17 |
| aarch64 | 对照 | 11/10/10 | 1019/1023/1027 | 209/203/203 | 832/833/827 | 19/17/17 | 2043/2014/2016 | 17/17/17 |
| aarch64 | 试验 | 11/10/10 | 249/220/224 | 208/202/202 | 100/96/95 | 27/25/25 | 341/325/329 | 26/25/25 |
| riscv64 | 早期 | 12/12/12 | 997/1021/1017 | 168/170/173 | 701/701/704 | 15/14/15 | 1779/1800/1803 | 14/15/15 |
| riscv64 | 对照 | 15/14/11 | 1232/1113/1001 | 229/197/167 | 840/760/695 | 21/17/15 | 2167/1925/1758 | 20/17/14 |
| riscv64 | 试验 | 16/16/16 | 212/205/208 | 167/174/169 | 27/27/27 | 24/24/24 | 222/222/224 | 24/25/25 |
| x86_64 | 早期 | 14/13/13 | 1005/955/956 | 174/173/166 | 702/681/678 | 20/19/19 | 1737/1696/1693 | 19/18/18 |
| x86_64 | 对照 | 13/13/13 | 937/956/959 | 159/160/163 | 675/671/673 | 18/18/19 | 1665/1665/1673 | 18/18/18 |
| x86_64 | 试验 | 12/15/15 | 265/194/188 | 167/163/163 | 29/28/28 | 27/26/26 | 214/209/208 | 31/28/27 |

文件 RX 映射的中位数分别从 2016、1925、1665 毫秒降至 329、222、209 毫秒。解除文件映射分别从 17、17、18 毫秒升至 25、25、28 毫秒。恢复空闲页的可写别名把一部分开销前移到释放阶段。RV64 和 AMD64 的匿名映射中位数各升 2 毫秒，AMD64 再读升 3 毫秒。RV64 对照的文件映射三轮从 2167 降至 1758 毫秒，单项小幅差异受负载影响。

## ARM64 原生编译

[编译探针](../../tests/selfhost/rustc.py)固定宿主 CPU 31，采用 12 GiB 内存、同一份 4 GiB Alpine 工具链卷的临时快照和 Alpine Rust 1.100.1-r0。卷摘要为 `e1c8e1e7bdec3ad869062ecdba662aa3a0a9b851ae50e45103a6e68781b427f2`。每次只运行一个编译来宾。程序仅打印 `GLENDA_RUST_OK`。取宿主相邻命令发送时间差，包含串口、提示符与调度开销，排除开机和最后的摘要计算。每项都启动新的 rustc 进程。

| 版本 | --version 两次，ms | --emit=obj 一次，ms | 编译、链接并执行三次，ms | 三次中位数，ms |
|---|---:|---:|---:|---:|
| 早期 | 7025/5089 | 8454 | 13710/14256/13414 | 13710 |
| 对照 | 3986/4385 | 8274 | 13447/13221/13469 | 13447 |
| 试验 | 2986/2358 | 6668 | 10515/11007/10672 | 10672 |

三份记录中所有命令均返回 0，每次执行均有独立的成功标记。每次开机在最后一轮结束后核对两个产物的 SHA-256，三份记录完全一致。

- 可执行文件 `6e3be8e1f1355444455ba36b184362c34fdd4fd39d10551589c23319ecb8f593`
- 目标文件 `e5ed5a51cf5de8c2ce0f4d8128fa9a37190d91c701a4b44ed1a950004722756c`

共核对九次映射、三次试验版 [VM 完整性检查](../../tests/selfhost/vm.c)和三次编译。检查了原始串口摘要、命令退出标记、刷盘状态、内存归还、环境回收和模拟器退出状态。小卷另通过 e2fsck -fn。开发阶段另一个混合改动的单架构镜像曾在计时结束后出现一次磁盘 FLUSH 超时（-110），同一镜像重跑通过，原因未定。这两次均未纳入配对数据。

## 复现

在仓库根目录运行 Bash。需要已缓存的离线构建输入、签名工具、三架构固件、Clang、LLD、e2fsprogs 和 [Alpine 夹具](alpine.md)。本次 LLGo 版本为 `36993b18d86e4b77221249972831fdeec2773038`。在全新目录中先构建试验版再构建对照，保留各自介质。重建时间、构建路径和新生成的测试凭据会影响摘要。仅比较同一组内共用的输入，保留私有日志于本地。

```bash
set -euo pipefail
D=$(mktemp -d "$PWD/target/vm-bench.XXXXXX")
base=d87b00f2dd0c3126b5d8be7a33991435466c894b
tip=038017659ffa5406121b6ab4e8a37c7eaf8d5183
mkdir "$D/src"
git archive "$base" | tar -x -C "$D/src"
mkdir -p "$D/src/target/host"
for f in keys llgo tools; do ln -s "$PWD/target/host/$f" "$D/src/target/host/$f"; done
export CARGO_NET_OFFLINE=true GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
export GLENDA_LLGO_REV=$(cat target/host/llgo/revision)
for v in trial control; do
    rev=$tip
    if [[ $v == control ]]; then rev=$base; fi
    git show "$rev:kernel/arch/src/vm.rs" > "$D/src/kernel/arch/src/vm.rs"
    (cd "$D/src" && cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine)
    cp -a "$D/src/target/image/glenda-alpine/release/universal" "$D/$v"
done
for f in "$D/control"/{BOOT*.EFI,m*.fat,bindings.json}; do cmp "$f" "$D/trial/${f##*/}"; done
python3 -B tools/alpine/fixtures.py --offline aarch64 riscv64 x86_64
for a in aarch64 riscv64 x86_64; do
    taskset -c 32 python3 -B tests/selfhost/vm.py "$a" --memory-mib 2048 \
        --disk "target/alpine/$a/system.ext4" --image "$D/trial" --output "$D/$a-vm"
    for v in trial control; do
        taskset -c 30 python3 -B tests/selfhost/vm.py "$a" --memory-mib 2048 --bench \
            --disk "target/alpine/$a/system.ext4" --image "$D/$v" --output "$D/$v-$a-map"
    done
done
```

如无现成的大卷，用已缓存的同一组认证包生成一份。不同工具链或卷内容应单独记录。下列两版必须共用同一卷，启动参数默认使用临时快照。回放读取本地记录，不启动来宾。

```bash
python3 -B tools/selfhost/packages.py --arch aarch64 --offline
python3 -B tools/selfhost/volume.py aarch64 --size 4 --preinstall --output "$D/toolchain.ext4"
for v in trial control; do
    taskset -c 31 python3 -B tests/selfhost/rustc.py --image "$D/$v" \
        --disk "$D/toolchain.ext4" --output "$D/$v-rust"
    python3 -B tests/selfhost/rustc.py --replay --output "$D/$v-rust"
done
```

## 常规系统服务对照

同一对启动盘另跑了 [13 项服务负载](../../tests/bench/guest.py)。每架构单独执行 AB、BA、AB 三轮，共 18 次启动。每次都从独立 Alpine 副本启动，完成后复读全部串口记录、命令、退出状态、原始计时和工作负载哈希。此处以两张对照盘和三个源根卷的实际哈希核对，结果只衡量这一组变更。完整系统验收另见 [Alpine 记录](alpine.md)。

| 架构 | fork、exec、wait 对照中位数 | 试验中位数 | 13 项加速比几何平均 | 试验组 sleep 3 宿主单核占用中位数 |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 37.59 ms | 31.48 ms | 1.0211× | 5.18% |
| RV64 | 32.64 ms | 29.17 ms | 1.0102× | 3.92% |
| AMD64 | 34.90 ms | 30.19 ms | 1.0006× | 5.18% |

新进程装入可执行文件受益较多。常规系统服务的整体变动小得多，AMD64 的 fstat 加速比为 0.960×。三个时点只能说明这台主机本次采样的结果。[逐项耗时、校验摘要及空闲 CPU 样本](vm-service-results.json)保留了所有三轮观测。可按以下命令生成和独立回放。BEFORE 和 AFTER 指前述两套介质所在目录，OUT 需为全新目录。本次选择宿主 CPU 37，工作卷放在宿主 tmpfs 上，测试未衡量物理磁盘的写入延迟。

```sh
taskset -c 37 python3 -B tests/bench/compare.py --before "$BEFORE" --after "$AFTER" \
    --output "$OUT" --repetitions 3 aarch64 riscv64 x86_64
python3 -B tests/bench/replay.py "$OUT" --before "$BEFORE" --after "$AFTER"
```

## 中等长度 ELF 段的权限批处理

一次 [BusyBox 启动](../../tests/bench/workload.c)包括 fork、装入动态链接的 `/bin/busybox true`、运行和 wait。在这三份 Alpine 夹具中，BusyBox 和 musl 的可执行段约为 353 至 842 KiB。装载器写入文件内容后会设置最终权限。原先这些段低于 2 MiB 的批处理门槛，每次改变内核别名权限都要逐页使地址转换缓存失效。

本次只把 [edit_aliases](../../kernel/arch/src/vm.rs) 的门槛降至 128 KiB。对至少 32 页的权限变更和清除操作，内核可以在分离用户页表后批量处理别名，返回前统一刷新。即使中途失败也刷新已修改的部分。小映射继续逐页处理，避免对普通匿名映射支付整表刷新的开销。2 MiB 的保留区粒度和按需分配策略、写时复制和执行权限检查保持原样。

### 门槛筛选

以 [ext4 连续块分配试验](ext4-bench.md)的试验版为本节对照，同一路径构建三个候选版本。每版的 24 个服务模块、三份 EFI 和绑定表与对照逐字节一致。固定宿主 CPU 30，QEMU 11.2.0 TCG 单核，2 GiB 内存和 tmpfs 上的独立 256 MiB Alpine 卷。每架构每版启动一次，每项测五轮，表中为每次操作耗时的中位数。按表列顺序编号 1 至 4，ARM64、RV64、AMD64 的启动顺序分别是 1234、4321、3142。

| 架构和负载 | 2 MiB | 64 KiB | 128 KiB | 512 KiB |
| --- | ---: | ---: | ---: | ---: |
| ARM64 启动，ms | 29.85 | 27.11 | 26.02 | 26.17 |
| RV64 启动，ms | 28.00 | 26.19 | 26.14 | 25.38 |
| AMD64 启动，ms | 28.47 | 25.52 | 26.23 | 29.66 |
| ARM64 匿名映射，µs | 194.12 | 214.31 | 204.25 | 184.39 |
| RV64 匿名映射，µs | 234.89 | 263.33 | 237.21 | 240.93 |
| AMD64 匿名映射，µs | 199.63 | 205.13 | 198.70 | 205.28 |

64 KiB 门槛使 ARM64 和 RV64 的 64 KiB 匿名映射、逐页写入和解除映射慢了 10.4% 和 12.1%。同组 ARM64 pwrite 和 RV64 fdatasync 分别慢了 8.4% 和 18.0%。512 KiB 门槛未覆盖 AMD64 的 musl 可执行段，启动慢了 4.2%。128 KiB 组的三个启动耗时均下降，仍保留 64 KiB 映射的原有路径，但 ARM64 匿名映射耗时也增加了 5.2%。单次启动中的波动无法分离，故另做独立配对复测。

### 128 KiB 配对复测

每架构按 AB、BA、AB 顺序启动六次，共 18 次。A 为上表 2 MiB 对照，B 为 128 KiB 版。每次启动各测 13 项，每项五轮，启动负载每轮执行八次。各次启动取五轮中位数，再分别比较 A、B 的三个中位数。最后一列为 13 项对照耗时与试验耗时之比的几何平均。

| 架构 | A 启动，ms | B 启动，ms | 启动耗时变化 | 64 KiB 匿名映射耗时变化 | 13 项加速比 |
| --- | --- | --- | ---: | ---: | ---: |
| ARM64 | 30.583 / 29.820 / 29.920 | 27.274 / 27.942 / 32.085 | -6.6% | -0.8% | 1.0166× |
| RV64 | 38.776 / 27.781 / 28.908 | 25.336 / 31.666 / 24.431 | -12.4% | -1.1% | 1.0228× |
| AMD64 | 35.069 / 29.181 / 32.953 | 29.603 / 26.946 / 29.460 | -10.6% | +1.7% | 1.0222× |

保留了 ARM64 第三轮和 RV64 第二轮的启动退化，以及 RV64、AMD64 第一轮偏慢的对照。常规服务整体收益小于启动收益。其余负载中，各架构耗时增幅最大的是 ARM64 fork 并写入 CoW 页（+0.8%）、RV64 pread（+2.0%）和 AMD64 fdatasync（+4.7%）。宿主还有其他任务，三轮样本不能证明这些小幅变化的原因，也不能外推到 KVM、裸机或完整编译。

[逐项耗时、检查点、空闲 CPU 和摘要](vm-threshold-results.json)来自独立回放，核验了 18 次启动的 1170 个原始样本、来宾命令、串口摘要、镜像与系统卷。另在 128 KiB 版上逐架构通过了 [VM 完整性检查](../../tests/selfhost/vm.c)。这组试验只衡量门槛变化，未合并同期的其他系统服务变更。

### 复现门槛比较

先按上文准备 Alpine 夹具及构建输入。以下脚本在同一目录重建四版，逐一比较模块、EFI 和绑定表。测试镜像只变更条件表达式，生产提交 `1371b9605a87d1c8ba705f3b2f421b4cf14b091d` 另加了两行注释。本次宿主 /tmp 为 tmpfs。

```bash
set -euo pipefail
D=$(mktemp -d "$PWD/target/vm-threshold.XXXXXX")
T=$(mktemp -d /tmp/vm-threshold.XXXXXX)
base=038017659ffa5406121b6ab4e8a37c7eaf8d5183
fs=ba79937b50fdfb5e0cf8f61a23de75d34dccc54e
mkdir "$D/src"
git archive "$base" | tar -x -C "$D/src"
git archive "$fs" services/fs/ext4/guest/{alloc,write}.go | tar -x -C "$D/src"
mkdir -p "$D/src/target/host"
for f in keys llgo tools; do ln -s "$PWD/target/host/$f" "$D/src/target/host/$f"; done
export CARGO_NET_OFFLINE=true GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
export GLENDA_LLGO_REV=$(cat target/host/llgo/revision)
export GLENDA_BUILD_JOBS=3 CARGO_BUILD_JOBS=3 GOMAXPROCS=4
for k in 2048 128 64 512; do
    if (( k != 2048 )); then
        git show "$base:kernel/arch/src/vm.rs" |
            sed "s/if bytes < BIG {/if bytes < $k * 1024 {/" >"$D/src/kernel/arch/src/vm.rs"
    fi
    (cd "$D/src" && taskset -c 24-26 cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine)
    cp -a "$D/src/target/image/glenda-alpine/release/universal" "$D/$k"
    for f in "$D/2048"/{BOOT*.EFI,m*.fat,bindings.json}; do cmp "$f" "$D/$k/${f##*/}"; done
done
for a in aarch64 riscv64 x86_64; do
    case $a in
        aarch64) order="2048 64 128 512" ;;
        riscv64) order="512 128 64 2048" ;;
        x86_64) order="128 2048 512 64" ;;
    esac
    for k in $order; do
        taskset -c 30 python3 -B tests/bench/guest.py --image "$D/$k" --output "$T/$a-$k" "$a"
    done
done
taskset -c 30 python3 -B tests/bench/compare.py --before "$D/2048" --after "$D/128" \
    --output "$T/pairs" --repetitions 3 aarch64 riscv64 x86_64
python3 -B tests/bench/replay.py "$T/pairs" --before "$D/2048" --after "$D/128"
for a in aarch64 riscv64 x86_64; do
    taskset -c 30 python3 -B tests/selfhost/vm.py "$a" --memory-mib 2048 \
        --disk "target/alpine/$a/system.ext4" --image "$D/128" --output "$T/$a-vm"
done
```

### AMD64 同步开销复核

初次三轮中，AMD64 的 `fdatasync_4k` 中位耗时增加了 4.7%。这个负载计入每次覆盖写 4096 字节和随后的 fdatasync，每次开机先预热一次，再测五轮，每轮六次。复用同一对介质、根卷、工作负载和 CPU，另跑六对交替启动，复读全部记录。每对启动各取五轮中位数。下表按轮次排列，单位毫秒。

| 批次 | 2 MiB | 128 KiB | 两组中位数之比减一 |
| --- | --- | --- | ---: |
| 初次 | 2.392 / 2.426 / 2.376 | 2.352 / 2.504 / 2.629 | +4.69% |
| 追加 | 2.527 / 2.646 / 2.694 / 2.617 / 3.334 / 2.642 | 2.509 / 2.576 / 2.409 / 2.590 / 2.501 / 2.561 | −4.14% |

追加的六对全部反向，保留了第五对偏慢的对照。合计九对的逐对耗时变化中位数为 −1.64%。以开机配对为单位，七对较快、两对较慢。若各对独立且两个方向等可能，双侧精确符号检验给出 p = 2 × (1 + 9 + 36) / 512 ≈ 0.180。测试顺序固定，宿主另有负载，且追加测试是根据首轮结果选择的。这个检验仅供描述，现有结果不足以确认稳定的退化或改善。

沿用上节命令，将 compare.py 的参数末尾改成 `--repetitions 6 x86_64` 并使用新的输出目录。单架构数据用 [report.py](../../tests/bench/report.py) 的 `replay_arch` 核对，另核对两张镜像摘要。追加批次 comparison.json 的 SHA-256 为 `0b1765df46108b0ee067a13f22b0af3d40c80ed6b8be6f518b531da735c8fe34`。

### RV64 多页可执行权限

[66 次启动对照](rx-bench.md)单独测量从读写转为读执行的成本。RV64 采用其中的 G 方案，用户页表脱离后，每次多页设权在返回前统一执行本地指令同步。可写可执行与可执行共享页仍被拒绝，单页路径仍立即同步。两对 8 MiB 设权耗时分别下降 13.6% 和 27.8%，完整文件映射的变化为 −2.1% 和 +0.4%。这项结果只适用于单核 TCG 的局部操作。
