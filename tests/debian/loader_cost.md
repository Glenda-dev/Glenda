# 私有只读装载的进程与 SQLite 对照

对照使用 f49d63b 的 AMD64 Linux 开发切片。候选仅增加私有文件页复用。两个版本使用同一份 Debian 服务卷的独立副本、2048 MiB 内存和 QEMU TCG。每批四个工作单元，来宾单调时钟计时。记录见 [逐批数据和摘要](loader_cost.json)。

## 结果

下表是混合运行的平均毫秒数，每格依次给出基线和候选。每种模式运行 5 次，第一次预热，统计后 4 次。

| 每批工作 | 四核 | 八核 |
|---|---:|---:|
| fork 后直接退出 | 138.0 → 199.5 | 136.0 → 272.3 |
| fork 并执行 true | 501.5 → 362.9 | 722.8 → 438.7 |
| SQLite 内存库 | 1609.5 → 729.7 | 2466.5 → 998.0 |
| SQLite 新文件库，FULL 单事务 | 1725.3 → 864.0 | 2598.4 → 1124.4 |
| SQLite 同进程五次 FULL 事务 | 2052.2 → 1236.3 | 2936.4 → 1502.2 |
| 四对线程 TCP 回环 | 274.7 → 261.0 | 268.7 → 267.9 |

独立八核 FULL 长测共 24 批，去掉预热后，均值从 2596.3 降至 1191.9 ms，最大值从 2662.5 降至 1324.9 ms。末六批均值分别为 2621 和 1187 ms。两次启动均检查了 386 次同步，实际屏障数分别为 1578 和 782，不同事务的交错会影响同步时合并的脏块。未改动同步、日志与持久化屏障代码。

**裸 fork 出现退化。** 混合八核最大值由 146.0 增至 436.8 ms。独立重复 24 批去掉预热后，四核均值 80.8 → 84.9 ms，八核均值 84.7 → 86.3 ms。前序负载影响尚未分离。基线先于候选测量，混合模式各轮按表中顺序正反交替，没有在两个版本间逐批切换。混合基线按 4、8 核运行，候选按 8、4 核运行。宿主有其他并发工作。短测仅报告实测样本和最大值，未估计高分位或真机效果。

## 复验

分别在两个源码快照中用同一个构建工具和配置执行 `./glenda --offline image --config x86_64-linux --dev-slice --image-dir DIR`。基线和候选的 DIR 分别为同一绝对目录下的 base 和 reuse。目录中需要完整的 glenda.img 和 boot.index。以下命令从带有脚本的快照执行。

```sh
set -eu
root="$PWD/target/loader-ab"
disk="$PWD/target/debian/services/x86_64/system.ext4"
probe() {
    python3 -B tests/debian/loader_cost.py x86_64 --disk "$disk" --cpus "$2" \
        --image "$root/$1" --case "$3" --output "$root/$1-$4-$2"
}
probe base 4 mixed tail
probe base 8 mixed tail
probe base 8 full long
probe base 8 fork fork
probe base 4 fork fork
probe reuse 8 mixed tail
probe reuse 4 mixed tail
probe reuse 8 full long
probe reuse 4 fork fork
probe reuse 8 fork fork
report() {
    python3 -B tests/debian/loader_report.py --disk "$disk" --root "$root" \
        --report "$root/result.json" "$@"
}
report
report --verify
```

单组原始结果使用原命令追加 `--replay`。汇总会先逐组复验启动、文件系统检查、串口哈希、命令与退出码、回执和原始计时。保有本次原始目录时可用 `--report tests/debian/loader_cost.json --verify` 复核仓库摘要。新运行会产生新的原始数据。

每条 TAIL 记录首数为批次号，模式后第一个数为整批耗时，单位均为纳秒。进程模式随后四个数为各次 fork 返回时距批次开始的累计时间，TCP 模式为四个 2 ms 休眠的实耗。每个 SQLite 进程独占一库，事务提交后读回行数、总和、BLOB 长度并执行完整性检查。TCP 仅使用来宾回环，逐条检查字节。脚本不关闭 FULL 同步或复用旧库。

## 设计取舍

- **只复用私有只读文件页。** 每次映射都先执行原有文件读取和权限检查。ext4 提供 inode、代次与 inode 校验信息，索引另含页偏移。租约、只读别名、整页 4096 字节和引用计数均需匹配。单靠时间戳或校验值无法排除同秒同长度写入。部分页、可写、共享、外部页和其他文件系统走原路径。后续 mprotect 加写使用已有的私有写时复制。
- **弱引用代替常驻页。** 每内核 4096 个槽共 96 KiB，只记录查找线索，冲突按未命中处理。每次查找或更新只在复制一个槽时持锁。关闭最后一个映射即可归还页，避免占用受限用户池。命中仍需一次真实读取和完整内容比较，优先保证新鲜性。对不同文件不做按内容合并。
- **保持分配策略与同步语义。** 另一版让分配器按队列延后复用刚释放的页。八核长测开头六批平均 1819 ms，末六批 2667 ms，基线末六批 2621 ms，没有持续收益。改用从固定零页复制、降低懒分配阈值也没有消除反复装载时的主要耗时。内存库同样能复现耗时增大，因此保留原有 FULL 屏障与每批进程数。没有证据可把全部差异归因于 TCG 的翻译失效或推广到真机。
- **内存压力按实测上限构造。** 不同根卷得到的用户池大小不同。使用 `file_views.py` 持续申请至 ENOMEM，并验证失败的 MAP_FIXED 未破坏旧映射。再归还 32 MiB，在剩余池中同时创建 144 个 1 MiB 视图，分别加写、修改并核对隔离性。释放后重新申请同等页数并再次核对 ENOMEM。另覆盖写入文件最后一字节、截断、删除重建、短读、关闭与 exec、共享写回、仅写描述符拒绝和 tmpfs 回退。

```sh
python3 -B tests/debian/file_views.py x86_64 --cpus 4 --disk "$disk" \
    --image "$root/reuse" --output "$root/views-x86_64"
```

其他架构可换成对应的 512 MiB 便携卷和通用镜像，静态探针使用相应的 `target/alpine/ARCH/probe-sysroot`。复验加上 `--replay`，需保留构建相同探针的编译环境。

[通用镜像的四架构压力结果](file_views.json)保留介质、探针、串口摘要和回收量。均分配四核和 2048 MiB。AMD64、RV64、LoongArch64 各记录 151 次写时复制，ARM64 记录 152 次。服务卷和便携卷可交还的内存池大小不同，压力线以本次来宾实际出现 ENOMEM 为准。每组检查四核队列全部收回、刷盘成功、私有写入隔离和内存再次耗尽。
