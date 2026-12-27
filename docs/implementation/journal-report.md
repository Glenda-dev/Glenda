# 异步写入试验的离线汇总

`tests/platform/journal_report.py` 为每个原始目录调用生产 `plic_journal.py --replay`，复算 NORMAL、DEPENDENT、CANCEL，逐字节比较试次摘要。汇总只输出一份 JSON 到标准输出，不启动来宾。输入按以下方式分组。

| 系列 | 后台日志页 | 补发用户执行许可 | 原位写回 | NORMAL 固定计算与计时 | NORMAL 根盘写限速 |
| --- | --- | --- | --- | --- | --- |
| ctrl | all | 关 | 关 | 开 | 无 |
| load 或 base | all | 开 | 关 | 开 | 无 |
| slow | all | 开 | 关 | 开 | 30 IOPS |
| wb | all | 开 | 开 | 开 | 无 |
| only | 关 | 关 | 开 | 关 | 无 |

各系列都使用四核异步模式。每个 `--series` 之后是系列名和按试验顺序排列的一个或多个前缀，脚本补上 `-journal-ARCH`，不按文件名排序。单架构可传 `--arch riscv64` 和原始目录本身。每次可以独立汇总一个系列，也可以在同一启动镜像内比较多组。同一系列的多轮目录要放在同一个参数内。load 与 base 是同一个配置的两个名字。slow 只改变 NORMAL 的写限速，only 同时改变计算负载与调度选项，不能用来估计单独开启写回的耗时差异。

从仓库根目录运行以下命令。输出文件放在原始目录之外。

```sh
root=target/v1/sym
python3 -B tests/platform/journal_report.py --image "$root/equal5Irq.img" --roots target/alpine \
    --series load "$root/equal5Load" --series ctrl "$root/equal5Ctrl" --series slow "$root/equal5Slow" > journal5.json
python3 -B tests/platform/journal_report.py --image "$root/equal6Irq.img" --roots target/alpine \
    --series wb "$root/equal6Wb" --series base "$root/equal6Base" --series only "$root/equal6Only" > journal6.json
python3 -B tests/platform/test_journal_report.py
```

复验时保留全部系列、轮次和架构参数，去掉输出重定向，添加 `--replay journal5.json` 或相应文件。重跑会重新读取原始目录，拒绝汇总内容或试验顺序改变。没有原始介质时可以省略 `--image` 和 `--roots`，此时只检查输入清单中的镜像摘要与每个架构的根卷摘要是否一致。清单与日志没有外部署名，离线重算无法认证一套被完整重造的记录，也无法从时延反推实际限速。保留原始证据及可信的外部摘要才能追溯来源。

## 读取结果

- `groups[].rounds[][ARCH]` 保留各轮原始输入和试次摘要的 SHA-256。选项严格匹配系列定义，探针源码、ELF 架构和同负载的二进制摘要均需相符。重复使用同一控制台记录会失败。
- `shared_ns` 和 `total_ns` 是 NORMAL 各次后台写入设备窗口的异核交集和总时长。每个窗口保留票据、阶段、发起核 `origin`、服务核 `executor`、设备核 `cpu`、时钟刻度和交集刻度。只计算 CPU 3 上线程 3 的计算区间，同核和无交集都为零。零值保留，未计时的 only 组输出 null 并保留设备路由。该指标不等于整个同步系统调用耗时。
- `cases` 保留每次控制台、离线检查和读回的摘要。检查五个完整的 e2fsck 阶段、卷标与结尾统计，`volume` 依次为已用 inode、总 inode、已用块、总块。原始测试在临时副本上执行过检查，离线汇总不能重新检查已释放的副本。
- `refill` 记录附加选择尝试次数、接受次数和峰值。取消试次需要观察到取消回执，依赖试次需要匹配代次的暂存回执。最终状态、在途计数和设备失败计数来自原始记录。缺失、错误退出、未回收、证据不一致均导致命令返回非零，不跳过故障轮次。

## 四架构实测

[独立线程补发](journal-refill.json)和[原位写回](journal-writeback.json)各用一张四切片镜像，共 72 次四核启动。每个选项在每个架构分别执行一次 NORMAL、DEPENDENT、CANCEL，并核对离线文件系统、卷内容、设备票据、卸载及退出。下表取 NORMAL 中固定计算线程与设备在途区间的交集，除以设备在途时间。第一张盘只计三次日志写，第二张盘开启数据写回后还计原位数据写。

|平台|不补发|补发|补发并限速 30 写/秒|第二张盘补发|第二张盘补发及原位写回|
|---|---:|---:|---:|---:|---:|
|AMD64|0.0%|100.0%|97.4%|100.0%|99.1%|
|ARM64|0.0%|100.0%|97.8%|83.8%|73.6%|
|RV64|28.4%|100.0%|96.7%|100.0%|74.8%|
|LoongArch64|12.1%|100.0%|96.2%|100.0%|83.5%|

每次原位写回涉及七段共 32,768 字节。单开原位写回的对照未启用时间跟踪，摘要中的时长均为空。这里比较的是来宾时钟上的并发区间。事务阶段、写入量及宿主负载影响结果，不能由此计算磁盘带宽或应用吞吐的变化。实现细节见[原位写回](resident-writeback.md)。
