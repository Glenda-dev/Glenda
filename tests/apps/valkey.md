# Valkey 与按需脏页统计

## 四连接 SET 与 GET 实测

从 GitHub [891acd1](https://github.com/Glenda-dev/Glenda/commit/891acd1e9e58e89144a39ba9208b80164d9bf02e) 构建的三架构统一盘上，使用 apk 在来宾中安装官方 valkey、valkey-cli、valkey-benchmark 9.2.2-r0。[两批 12 次引导](valkey-bench-results.json)全部通过。每批每架构启动一个独立私有卷，测试后关机并在同一卷上再次启动，检验 RDB 摘要、数据和文件系统。基准在首次引导时运行。每个架构的第二批使用新卷。

| 架构 | 首批 SET 请求/秒 | 首批 GET 请求/秒 | 复测 SET 请求/秒 | 复测 GET 请求/秒 |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 449.94 | 454.55 | 458.19 | 462.43 |
| RV64 | 657.89 | 627.94 | 604.23 | 405.27 |
| AMD64 | 422.83 | 428.72 | 392.54 | 402.01 |

首批按 ARM64、RV64、AMD64 顺序运行，第二批反向。每个客户端和服务器都在同一台单 vCPU、2 GiB 的 QEMU TCG 来宾内，使用回环 TCP 和 4 个连接。两批都固定在宿主逻辑 CPU 19，关闭全量系统调用跟踪。每项先预热 100 个请求，再各跑 3 轮、每轮 400 个请求。表中为三轮每秒请求数的中位数。服务器的 `INFO commandstats` 增量核对每项请求数量，拒绝失败或被拒绝的请求。两批合计 14,400 个计时请求及 1,200 个预热请求。

回放保留每轮 CSV 中的速率、p50 和 p95，以及服务器两次 TIME 之间的微秒数。单项毫秒数从请求数与速率估算。整轮时间包含进程启动。AMD64 的每轮基准工具均报告未知时钟源并放弃 TSC。首版回放器没有识别该提示与时间戳共用一行的输出，首次 AMD64 回放失败。修正后只接纳已知的完整提示和合法的数字时间戳，两批均已复核。另有一次 ARM64 预跑在回放器增加重试字段时出现格式差异，未计入上表。宿主同时运行多个自举编译，尤其 RV64 GET 两批差距明显。这些读数适合用来跟踪该测试环境中的波动，不能代表硬件极限。

在系统卷、网络探针和引导盘就绪后执行。输出目录应保留在本地，包含 APK 安装结果、命令、串口及卷检查记录。沿用相同环境和路径运行最后一条命令即可离线复核。

```bash
set -eu
umask 077
IMAGE=$PWD/target/image/glenda-alpine/release/universal
out=$(mktemp -d)
for batch in first second; do
    arches="aarch64 riscv64 x86_64"
    if test "$batch" = second; then arches="x86_64 riscv64 aarch64"; fi
    for arch in $arches; do
        taskset -c 19 python3 -B tests/apps/valkey_bench.py run "$arch" \
            --image "$IMAGE" --output "$out/$batch/$arch"
    done
done
python3 -B tests/apps/valkey_bench.py summary --image "$IMAGE" "$out/first" "$out/second"
```

## 在同一引导镜像上复测

按 [Alpine 应用实测](README.md) 准备三种系统根卷、动态网络探针、musl 头文件、Clang、QEMU 及固件。确认宿主有足够的可用内存和 /tmp 空间，使用可用的 CPU。每次使用一个新目录。每次只启动一台 2 GiB 虚拟机，克隆 256 MiB 根卷到 /tmp。私有原始记录保存在宿主 target 目录。以下命令在仓库根目录执行。

```sh
set -eu
umask 077
image=target/image/glenda-alpine/release/universal
out=$(mktemp -d target/valkey.XXXXXXXX)
for arch in aarch64 riscv64 x86_64; do
    taskset -c 28 python3 -B tests/apps/smaps.py "$arch" --image "$image" --output "$out/smaps-$arch"
    taskset -c 28 python3 -B tests/apps/valkey.py "$arch" --image "$image" --trace --output "$out/kv-$arch"
done
taskset -c 28 python3 -B tests/apps/smaps.py aarch64 --paired --image "$image" --output "$out/cost"
python3 -B tests/apps/valkey_summary.py --suite "$out" >"$out/summary.json"
```

来宾从 Alpine v3.25 main 通过 HTTPS 更新索引，由 apk 验签并安装 valkey、valkey-cli 和 valkey-benchmark。仓库内容可能更新。服务仅监听来宾 127.0.0.1:6379，保留保护模式和原版启动自检。QEMU 不转发该端口。没有给数据库配置密码或外部访问。

首次启动验证 PING、SET、GET，精确比对 MULTI、三条排队操作及 EXEC 返回值。四个客户端各执行八次 INCR，合并和排序返回值后要求恰为 1 至 32。两秒过期键要先能读出，三秒后必须不存在且 TTL 为 -2。随后运行四连接、每项 100 请求的 SET、GET 短测，执行 SAVE、SHUTDOWN SAVE，等待服务正常退出。关机后执行 e2fsck -fn。第二次引导使用同一写层，开服前核对 RDB 文件的 SHA-256，确认服务从磁盘加载后读回持久键、事务值 42、计数 32 和过期键缺失，再正常停止并检查文件系统。

短测使用来宾回环和完整串口跟踪，包含 QEMU TCG、单核调度和宿主负载影响。结果仅用来确认这组请求完成，不适合比较真实硬件吞吐量或架构优劣。完整回放只接受每架构各一份双引导记录和一份探针记录，另有一份 ARM64 成本测量，要求所有引导镜像摘要一致。ENOSYS 仅统计串口完整跟踪捕获到的系统调用。ARM64 额外核对两次运行 Valkey 脚本期间成功的 4 KiB madvise 调用。串口只记录前两个参数和返回值，无法直接区分 advice 值。MADV_FREE 的参数和行为由独立探针检查。

## 可观测范围

G18 上 ARM64 的原版 Valkey 在启动期间读取 /proc/self/smaps 失败，未能完成 ARM64 写时复制检查。RV64 和 x86_64 的 G18 首测没有该阻塞。修复后未使用 ignore-warnings。独立 [smaps.c](smaps.c) 验证同值写回、跨页建议、未映射空洞、内核拷贝、文件映射、写保护、父子隔离、已打开描述符的权限及 exec 后重新启用。特别检查 fork 后一个共享页 Shared_Dirty 为 4 kB，邻接干净页为 0，子进程写入后变为私有脏页，父进程字节保持原值。

- 首次成功的非空 MADV_FREE 或读取 smaps 会给当前地址空间启用跟踪。fork 继承开关，exec 切换到新地址空间时重新开始。旧的未跟踪可写页以 Dirty_Unknown 报告大小，略去无法确定的脏页数值。后续写入、私有写时复制或成功重置后可重新确定脏页状态。
- MADV_FREE 先验证完整范围。仅清除独占匿名页的脏标志并重新保护。保留页内容，暂不实施压力回收。与其他地址空间共享的私有页保持原状态。普通读写不会触发启用跟踪。共享文件仍沿用原有写回跟踪。
- smaps 只允许当前进程读取，不输出物理地址。按连续虚拟页的权限、后备和记账状态分段，提供 Size、Rss 和可确定的 Shared_Dirty、Private_Dirty。分段可能比原始 mmap 更细，文件名、偏移、设备和 inode 未还原。常驻量排除固定零页，共享按映射引用数判断。各次读取重新遍历页表，进程同时改变内存时可能观察到不同状态。对大地址空间频繁分块读取会增加遍历开销。

## 首写代价

提交 9f943fb 中 ARM64 动态 [pagecost.c](pagecost.c) 二进制 SHA-256 为 `13917b049042e86a517b5ce9f8eed4d1320f49eb7c7f0c4bf2ff986a7a2cb420`。在相同 CPU 亲和性下用来宾 CLOCK_MONOTONIC 测九轮，每轮匿名私有映射 128 个 4 KiB 页，顺序每页写一个字节，再次修改，fork 子进程逐页修改并等待退出，验证父进程原值。去掉首轮后，各列分别取其余八轮中位数，单位为纳秒。各行代表独立开发构建，不能排除其他源码差异及宿主负载。

| ARM64 开发构建 | 映射 | 首写 | 重复写 | fork、子进程写、等待 |
| --- | ---: | ---: | ---: | ---: |
| G18 | 530992 | 110712 | 108336 | 6272016 |
| 全部首写保护 | 2267880 | 4297656 | 111568 | 6109624 |
| 保留独占非执行页的可写内核别名 | 548240 | 3002528 | 112960 | 6351784 |
| 额外尝试 ARM64 单页失效，已撤回 | 550000 | 2909944 | 113496 | 6377112 |
| 按需跟踪，普通路径 | 566744 | 109080 | 106528 | 6274400 |

默认普通路径的首写耗时接近基线。启用跟踪后仍需为干净页的首次写入处理异常，写入密集的进程可能承担显著成本。

## G21 同镜像复核

提交 `9f943fbbcd5a68cd91bc60c8aa52cbcb4a2dd672` 的通用镜像 SHA-256 为 `158189f86feb64ab3d2c28c37532fc9ba64ff97848bd214eaa70ef456102faed`。测试脚本随后增加了成对测时与回放校验。三架构均安装 Valkey、CLI 和 benchmark 9.2.2-r0，完成双引导及 smaps 探针。六次应用引导的跟踪中未见 ENOSYS。六次应用引导、三次 smaps 探针和一次成对测时共十次 e2fsck -fn 均返回 0。以下吞吐量单位为请求/秒，延迟为毫秒。索引、RDB、探针和报告摘要见 [核验结果](valkey-results.json)。

| 来宾 | SET | GET | SET p95 | GET p95 |
| --- | ---: | ---: | ---: | ---: |
| aarch64 | 115.21 | 115.61 | 29.263 | 37.727 |
| riscv64 | 85.11 | 86.58 | 53.471 | 55.007 |
| x86_64 | 85.54 | 88.26 | 53.183 | 56.191 |

ARM64 的 --paired 在同一次引导内依次启动同一动态探针两次。第二次先对单独一页执行 MADV_FREE 并解除映射，再开始计时。每轮操作和中位数算法同上。普通路径与启用跟踪后的 128 页首写分别耗时 0.108 和 2.909 毫秒，重复写分别耗时 0.105 和 0.108 毫秒。这个对照不含首次启用时扫描已有映射的开销。
