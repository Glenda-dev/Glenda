# Portal 接收端的传输回执

2026-12-26 在 Linux AMD64 上对比 `3561e25` 和 `26d2bde` 的
[`bulk.go`](../../services/network/portal/bulk.go)，使用相同的
[Go 基准](../../services/network/portal/bulk_bench_test.go)。主机为 Xeon E5-2696 v3，
两个可执行文件用 Go 1.27.5-X:nodwarf5 编译。每次用 `taskset` 绑定逻辑 CPU 16，
设置 `-test.cpu 1` 和 `-test.benchtime=300ms`。连续做 12 对，对内顺序交替 AB、BA。
保留首轮和全部慢样本。主机还承担其他构建和 QEMU 负载。

| Go 基准 | 原实现 ns/op | 新实现 ns/op | 原耗时 / 新耗时 | 新实现耗时更低的轮数 |
| --- | ---: | ---: | ---: | ---: |
| 重试最后一条 BEGIN，1 条记录 | 100.60 | 107.05 | 0.94 | 1/12 |
| 128 条 | 270.75 | 155.50 | 1.74 | 11/12 |
| 1,024 条 | 2,601.00 | 160.40 | 16.22 | 12/12 |
| 4,096 条 | 15,244.50 | 162.90 | 93.58 | 12/12 |
| 新 Op 的 BEGIN 和 RELEASE | 7,507.00 | 682.20 | 11.00 | 12/12 |

表中为各列独立中位数和中位数之比。[逐轮记录](portal-performance.json)含迭代次数、耗时、
分配字节、分配次数。重试组在计时前释放前面所有条目，只留下一个活跃 Token，
新旧实现每次均分配 16 B、1 次。单条记录的中位数回退约 6.4%。
最后一组每次发起不同的 32 B 预约后立即释放，每 4,096 次更新关联，包含新建索引与回执的分摊成本，
每次分配中位数从 699 B 降到 533 B，仍为 2 次。以上测量均不含有效载荷 I/O、网络、持久化及调度切换。
应用吞吐参见[原生 Nginx](native-nginx.md)。

前八条回执顺序查找，第九条起建立带 SID、Op、Context、Index 和 Purpose 的索引。
Token 的代次在本方向的随机起点上递增，查找时还要比对完整 Token。释放归还活跃槽位和已清理的
暂存空间，旧代只可命中自己的终态。无法确认撤销的设备窗口仍占用配额。
历史记录受关联的 MaxTransfers 限制，槽位复用不会清除重试依据或提供无限期的去重。

## 复现

从包含基线提交的完整 Git 仓库运行，按本机允许的 CPU 集合替换 16。脚本在旧版本构建中用
Go overlay 替换一个文件，同时移除依赖新内部结构的测试文件。重放需要保留同一构建树、
两份测试程序及完整的 24 份日志。原始日志本身不证明 CPU 绑定。

```sh
out=$(mktemp -d)
python3 -B tests/bench/portal.py --cpu 16 "$out/run" > "$out/summary.json"
python3 -B tests/bench/portal.py --cpu 16 --replay "$out/run" > "$out/replay.json"
cmp "$out/summary.json" "$out/replay.json"
go test -race ./services/network/portal/... ./tests/cluster/flowtest
```
