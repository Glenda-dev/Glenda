# Native Nginx 在隔离 QEMU 中的客户端测量

[验收环境](native-nginx.md)中使用同一版 Nginx、节点根和 RNIC。运行前将本次构建的提交 ID 放入环境变量 `GLENDA_REVISION`。未设置时报告为 null，另保留应用、配置和实际 ESP 的 SHA-256。仅在现有隔离测试网内运行。下例使用 profile 0。profile 1 需要改为 `--profile 1 --allow-isolated-rc`，独立保存结果。每个试次用全新的报告目录。

```bash
arch=aarch64
mode=off
n=10
clients=1
for policy in 4 12; do
  python3 -B tests/cluster/run.py "$arch" --glenda "$glenda" \
    --root "$nodes" --rxe "$rxe" --cold-only --timeout 220 --profile 0 \
    --workload nginx --web "$policy" --web-root "$work/web/sendfile-$mode" \
    --bench "$n" --bench-concurrency "$clients" \
    --report "$work/trial-$arch-$mode-$policy"
done
python3 -B tests/native/http_check.py "$single_esp" --mode bench --arch "$arch" \
  --requests "$n" --concurrency "$clients" --report "$work/single-$arch-$mode"
python3 -B tests/cluster/bench.py --single "$work/single-$arch-$mode/report.json" \
  "$work/trial-$arch-$mode-4" "$work/trial-$arch-$mode-12" > "$work/comparison.json"
python3 -B tests/cluster/web_report.py "$work/trial-$arch-$mode-12"
```

单机 ESP 必须独立装配成对应配置。打开 sendfile 时单机命令同时传入 `--sendfile`。单机走回环端口转发，集群走隔离网桥。比较脚本按架构、版本、线程池、sendfile、并发连接、预热次数、请求数和字节数关联单机长连接报告，缺测时保留空列表。单机已有报告不能证明相同宿主或构建，请另行核对试验记录。各试次分别输出，不跨场景合并分位数。

## 口径

- `--web 4` 是 A、B 同时在线的分布运行。`--web 12` 在 A 及其适配器退出、旧连接续读和新连接成功后才计量。两组的等待与迁移策略不同，不能把差值完全归因于 A 离线。迁移前并发请求只有一次，见 `transition.concurrent_request_ns`。它不参加分位数计算。
- `--bench N` 在原验收之后先用一条连接请求 index.html 五次。接着每个客户端各做 N 次新连接和 N 次长连接请求。长连接每客户端保持一个 socket。两类均读 199 字节小文件，逐次验证状态、长度、内容、ETag、服务端版本和 socket。客户端无自动重连。记录预热，未逐出缓存，也未测命中率。单机预热后直接测长连接。
- 每批墙钟时间从创建客户端线程池前到其退出，包含 TCP 建连、收发和核验，不含批后等待任务完成。吞吐给出请求每秒与有效正文每秒。`latency_us` 从发送 HTTP 请求到读完整个响应。`through_check_us` 含核验及新建连接的开销。两者都用升序第 ceil(p × 样本数 / 100) 项。样本少于 100 时 p99 等于最大值。长连接另报相邻两次响应核验完成间隔的最大值。
- 每批以 B 串口完整行划分区间。核对服务端 accept 和客户端地址，确认 F9 或 F12 的每个文件对象从偏移零连续到文件末尾。按 TID 列出成功字节。F12 的 EAGAIN 不累计字节。两条路径均通过 [descriptor.read](../../services/management/nginx/files.go) 填充提供者缓冲，因此可证的复制下界等于已交付正文长度。未计其他层次及硬件 DMA，不能据此声称零拷贝。等待登记数只计本区间 B 记录的新增 epoch、serial，按 target 分列。零条日志不代表整个系统没有等待。
- `source_metrics` 单列 A 本地从进入 Freeze 到确认目标激活并退役的持续时间。初次分布移动 TID 4，撤离另有 TID 5、3、2。A 的最后一笔 COST 报告给出存储控制累计 staged 字节和卷封闭到确认 B 接管的 pause_ns。这些计数包括前期工作，不计入 HTTP 批次。窗口可以重叠，不能相加。客户端单调时钟独立给出撤离屏障、源停止到续读、旧连接读出前 4096 字节至续读一字节的空窗与原连接各读进度点之间的最大间隔。这一空窗含人为停读及并发请求。调度器内部停顿未单独测量。
- `bench.json` 保存逐笔请求。根目录串口日志是追加负载前的原始快照，`bench-load/` 是保留追加负载的完整输出。汇总会复核原链、B 日志片段和 HTTP 统计。无报告为 not_run，运行阻塞为 blocked，校验失败为 semantic_failure，仿真通过为 simulation_pass。额外负载的成功不能代替原验收，也不证明实机通过或正式四片覆盖。单测 `python3 -B tests/cluster/test_bench.py` 不运行网络负载。
