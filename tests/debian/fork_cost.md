# fork 页表遍历和退役

## 选择与边界

每次 fork 都重新建立子进程的私有页表。父进程、子进程、内核别名各有一个局部游标，只保存根、当前 2 MiB 区间和经验证的末级表物理地址。命中仍检查 CorePool 范围，逐槽读写保留 volatile 语义。跨区间重新查路径，缺失的高层子树和完整保护块仍可整块跳过。清理在 prune 和回收页表前结束。没有把指针、用户页引用或跨操作缓存留给下一次调用。

共享整张末级页表还要追踪每个根何时分裂、硬件何时写回访问位、何时可回收。局部游标保留原有逐页授权、父页降权、引用计数、失败回滚和 TLB 退役顺序。已共享的文件内容照旧由私有写时复制保护。页表层数固定时，遍历仍与待处理页数线性相关。优化减少重复读上级表，未改变从服务请求进入内核的次数。

[边界实测](fork_ranges.json)使用同一通用镜像和各自私有 Debian 卷，四核、2048 MiB。每架构三次在指定地址保留四个 2 MiB 保护块，两次跨 1 GiB 边界，一次仅跨 2 MiB。父进程分裂中间两个块并留空一页。每轮四个子进程验证边缘页、空洞和保护，改写私有页、填洞、分裂外块并更新共享页。交替直接退出和 exec。父进程检查原值、空洞、保护和共享更新，全部解除后重建并检查零值。原始串口还检查 CPU 回执、四核退役和内存归还。

```sh
python3 -B tests/debian/file_views.py "$arch" --case ranges --cpus 4 \
    --image "$image" --disk "$disk" --output "$out"
```

同一命令追加 `--replay` 复验。工具链位于非默认路径时两次均加 `--sysroot "$sysroot"`。

## 分离诊断与应用耗时

[诊断记录](fork_vo.json)取自独立计时镜像，在内核服务入口与 VM 方法入口、出口采样来宾计时器，按调用累计，包含抢占和嵌套耗时，不能相加。计时钩子未进入交付内核。八核裸 fork 的 96 次 share 合计 183 → 122 ms，98 次 destroy 为 156 → 114 ms，15263 次 resolve_cow 为 208 → 246 ms。八核混合运行的 100 次 share 为 419 → 279 ms，1845 次 clear_range 为 505 → 331 ms。182 次 destroy 为 699 → 323 ms，旧侧单次最长 186 ms，需注意离群值。

混合运行中，ENV 13（含共享地址空间的线程创建）、15（结束 exec）、16（撤销上下文）分别调用 142、82、142 次，两版相同。ext4 读写分别为 4171 和 4620 次，VFS 为 34321 次。按大小分类的长 copyout 为 2505 → 2506 次。另一次探索将局部游标用于零页建图，3080 次建图从 4118 降至 3894 ms。仅一组且环境波动，未纳入正式候选。

[逐批计时](fork_interleaved.json)来自未插桩的 AMD64 开发切片。基线为 f49d63b 加私有只读文件页复用，候选仅另加局部游标。QEMU TCG、2048 MiB、同一 Debian 服务卷的独立副本。[工作量与结果校验](loader_cost.md)保持相同。每批四个工作单元。每个模式首批预热，裸 fork 和持久化长测各余 23 批，混合每次启动每模式余 4 批。首组基线沿用上一轮的原始记录，之后补做四次新启动的八核交错测量。宿主同时存在其他构建和模拟，不据此推算真机性能。

表中每格以毫秒给出平均值，左为基线，右为候选。最后一列仅汇总四次交错启动，每侧各 8 批。

| 每批工作 | 四核混合 | 八核混合 | 八核交错混合 |
|---|---:|---:|---:|
| fork 后直接退出 | 199.5 → 168.7 | 272.3 → 273.1 | 275.9 → 246.8 |
| fork 与 exec true | 362.9 → 380.0 | 438.7 → 483.1 | 513.0 → 481.4 |
| SQLite 内存库 | 729.7 → 778.0 | 998.0 → 1084.2 | 1193.5 → 1076.1 |
| SQLite 文件 FULL 一次事务 | 864.0 → 956.3 | 1124.4 → 1257.3 | 1299.4 → 1260.8 |
| SQLite 文件 FULL 五次事务 | 1236.3 → 1312.2 | 1502.2 → 1644.5 | 1718.2 → 1590.4 |
| 四对线程 TCP 回环 | 261.0 → 284.6 | 267.9 → 292.3 | 286.9 → 274.0 |

独立裸 fork 四核 84.9 → 81.6 ms，八核 86.3 → 86.3 ms。独立 SQLite FULL 八核 1191.9 → 1277.6 ms。

非交错的应用测量有多项变慢。交错运行的后两次分别为基线和候选，期间另有宿主压缩旧构建目录。各组方差和测试顺序均可能影响结果。可以确认此次地址空间复制与退役路径少做了重复查表。当前数据不足以声称应用稳定提速，特别是原先文件页复用后混合裸 fork 的退化仍未消除。

## 复跑计时

将同配置开发镜像目录放入 `$root/before` 和 `$root/after`，`$disk` 指向同一份 Debian x86_64 测试卷。所有输出目录需要是新路径。每次运行完成后可给原命令追加 `--replay`，汇总也会先逐组复验。

```sh
probe() {
    python3 -B tests/debian/loader_cost.py x86_64 --disk "$disk" --cpus "$2" \
        --image "$root/$1" --case "$3" --output "$root/$1-$4-$2"
}
for side in before after
do
    probe "$side" 4 mixed tail
    probe "$side" 8 mixed tail
    probe "$side" 4 fork fork
    probe "$side" 8 fork fork
    probe "$side" 8 full long
done
probe after 8 mixed switch1
probe before 8 mixed switch2
probe before 8 mixed switch3
probe after 8 mixed switch4
report() {
    python3 -B tests/debian/loader_report.py --interleaved --disk "$disk" \
        --root "$root" --report "$root/result.json" "$@"
}
report
report --verify
```

原始目录保留时，可使用 `--report tests/debian/fork_interleaved.json --verify` 核对本轮摘要。新运行的计时和串口哈希会变化。
