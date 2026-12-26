# ext4 分片读取

在一次同步读取中，如果多个逻辑区间落在同一个已经校验的外部 extent 叶块，文件服务可以复用该次 CRC32C 校验。读完即丢弃记录。换到另一个叶块、进入下一次读取、遍历索引或修改元数据都需要重新校验。目标缓冲区与卷窗口分离，读操作期间卷由同一个服务独占。

## 来宾测量

在提交 `b778132d0d73` 的三架构 GPT 上仅替换 [ext4 读取实现](../../services/fs/ext4/guest/read.go)。两组镜像、对照摘要和每次启动的读延迟记录在[原始数据摘要](extent-performance.json)。每个 QEMU TCG 来宾使用一个 vCPU、2 GiB RAM。每次开机测量连续文件和 16 个 extent 的文件，各做 128 次 64 KiB `pread`，核对内容、边界、实际物理区间和关机后文件系统。

第一轮每个架构做六对交替启动。表内时间是每次操作的微秒数，各列取六次启动的中位数。

|架构|分片原版|分片优化后|延迟变化|连续文件变化|
|---|---:|---:|---:|---:|
|ARM64|399.51|187.53|−53.06%|+0.03%|
|RV64|330.07|123.07|−62.72%|−0.90%|
|AMD64|412.75|182.00|−55.91%|+0.41%|

第二轮交换两份镜像的位置，每架构再测四对。ARM64 的分片读取从 402.17 降至 183.20 µs，RV64 从 320.40 降至 120.52 µs，AMD64 从 412.49 降至 178.36 µs。合计 60 次独立启动，分片读取的 30 对测量全部更快。连续文件变化较小且方向不一致。宿主 Go 微基准的 16 段样本中位数从 76,424 降至 14,067 ns/op，两组均为零次堆分配。这些数字仅适用于这两版镜像和给定工作负载。

## 复验

使用同一工具链和发布配置生成两份镜像目录。第二轮把命令中的 `before` 和 `after` 参数对调，使用新的输出目录并将次数改为 4。

```sh
go test -tags glendaguest -race -count=3 ./services/fs/ext4/guest
go test -tags glendaguest -run '^$' -bench '^BenchmarkReadLeaf$' -benchmem ./services/fs/ext4/guest
python3 -B tests/bench/compare.py --fragmented --repetitions 6 \
  --before "$BASE" --after "$OPT" --output "$OUT" aarch64 riscv64 x86_64
python3 -B tests/bench/replay.py --fragmented "$OUT" --before "$BASE" --after "$OPT"
```
