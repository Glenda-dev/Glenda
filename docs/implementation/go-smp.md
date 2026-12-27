# Native Go 多线程与对称执行

这一组试验使用官方 Go 工具链的调度器、堆、GC、计时器和通道。构建器用 overlay 替换四个架构的进程入口、系统线程入口、TLS、时钟和等待适配。不会改动 GOROOT。运行于 Glenda Native ABI，来宾不启动 Linux Persona。内核仍需串行执行有副作用的服务方法。GC 使用 Go 安全点，尚无基于信号的异步抢占。

## 装配与运行

1. 为同一棵 rootfs 的四个切片编译静态 init。运行时文件为 `etc/glenda/runtime`，值为 `go-smp-v1` 加换行。服务文件为 `etc/glenda/services`，值为 `unix-v1` 加换行。构建工具与内核共同验证声明，拒绝未声明的线程入口或缺少执行权限的入口。既有 `go-v1` 使用原来的单 M 启动方式。
2. GNA1 启动记录提供 `GLENDA_NCPU`，取实际可调度 CPU 数。重复环境名会被拒绝。测试记录 Go 的初始并行度，然后显式设置两个 P 检查工作线程。单核也要完成工作和计时等待，只在多核下要求两个线程同时运行。测吞吐时改用与在线核数相同的 P 数和工作线程数。
3. 另一种签名组合 `go-cluster-smp-v1` 与 `cluster-v1` 供[三节点成员服务](../../tests/cluster/README.md)使用。独立限定节点配置、TCP 及卷方法。受管程序迁移、Persona、共享内存和 RNIC 试次保留原入口。常驻节点不等待进程退出，首次观察到真实的双核执行区间后，在服务门内输出一次记录。此项只证明多核运行。

在仓库根目录构建宿主工具后，可在空的报告路径运行以下命令。脚本构建一个四切片镜像，循环使用各架构的 UEFI 固件。

```sh
python3 -B tests/gonative/overlay.py
python3 -B tests/gonative/smp.py --glenda ./glenda --report "$OUT/go-smp" \
    --arch x86_64 aarch64 riscv64 loongarch64 --cpus 2 1 4 8 --clock gate local
python3 -B tests/gonative/smp_report.py --matrix "$OUT/go-smp"
```

已有测试镜像可用 `--image` 代替 `--glenda`。使用相同程序、不同的工作负载时需要分别构建对应镜像。

## 证据

- [28 次启动](go-smp.json)共用一张磁盘。四个架构的单核测试完成工作。所有 24 次多核试验都找到了同一对 Go 工作线程、不同 CPU 和两个计算区间的正时间交集。各次最长交集至少 6.62 毫秒。每轮还核对 8192 个对象、4 次强制 GC、至少 1 毫秒的定时等待和进程正常退出。508 个改写或删除记录的反例均被拒绝。开启本地读钟的 7091 次调用中有 6909 次在调用核直接返回，其余 182 次经共享服务处理。
- [16 次回收压力试验](go-churn.json)覆盖四个架构的 1、2、4、8 核。共 2048 次锁定线程退出，每次都比对应用、内核和回收标记。观察到 1976 次栈复用。[校验器](../../tests/gonative/churn.md)要求上一代已经回收，且同一栈不存在重叠的生存期。最后一批暂未复用的栈由后续 M 创建或进程销毁回收。
- [固定工作量 56 次](go-smp-bench.json)与[基准口径](../../tests/gonative/bench.md)。每项两轮，单核用共享服务计时。8 核选择本地读钟时，相对单核的计算吞吐为 AMD64 3.59 倍、ARM64 3.13 倍、RV64 2.15 倍和 LoongArch64 1.67 倍。1024 次逐条 JSON 服务请求依次为 1.02、0.99、0.46 和 0.38 倍。每次请求均经通道转发、解析、组装和检查，包含一次强制 GC 与定时器。该负载中协调线程与锁定的工作线程频繁交接。不能从纯计算结果推断服务吞吐。测量使用共享宿主的 QEMU TCG，两轮不足以估计尾延迟或生产容量。
- [队列接纳与确认](../../tests/gonative/bench_queue.md)单独对账。进程终止时可能还有已发布、未进入服务的请求或尚未发布的调用。按 CPU、逻辑线程号和方法记录在途状态，禁止将其计入成功。正常返回、未接纳回退和已经提交后再进入服务均分开统计。

## 未使用文件服务时退出

原来首次进入 UnixFiles 的调用即便是退出，也会先把整份 Native 文件目录装入 tmpfs。现在退出前先处理 FIFO 和共享表，再逐一释放已有描述符、根和工作目录。没有打开过文件表的进程跳过建立新表与导入文件。原生卷被实际使用过的情况也由单测检查。

[24 次四核交叉试验](go-reap.json)核对固件、内核、根目录和其他模块摘要，唯一替换的是 UnixFiles。引导索引与整盘摘要随模块重新生成。每个平台各执行三组，逐组交换先后次序。表中仅包含退出时的文件清理，毫秒中位数。

|平台|原路径|跳过未使用的初始化|
|---|---:|---:|
|AMD64|155.40|0.95|
|ARM64|160.47|0.93|
|RV64|165.00|0.76|
|LoongArch64|116.35|0.83|

```sh
python3 -B tests/gonative/reap.py --before "$BEFORE_DIR" --after "$AFTER_DIR" \
    --rounds 3 --report "$OUT/reap"
python3 -B tests/gonative/reap.py --replay "$OUT/reap"
```

`glenda.native.overlap=on` 启用有限的内核执行记录和退出耗时。它会增加诊断成本，调度器仍须完成真实执行许可和回收。每个线程槽保留最长的 16 个片段，另有线程对的记录。日志丢样或观察不到业务区间交集时不报告已证明的并行。

## 构建与通知协议

`tools/gonative/build.py` 固定使用所选本地 Go 工具链。覆盖文件与 Go 看到的 GOROOT 路径一致，包括符号链接。根卷检查会拒绝 SMP 依赖方法被禁用、预置 `GLENDA_NCPU`、启动表无剩余位置和线程槽少于两个的情形。线程槽还用于 sysmon、模板和等待回收的 M。线程限额接近 P 数时给出提示，应用仍可自行设置 GOMAXPROCS。

`--smp --park registered` 是独立实验项。只有调度器和运行时读写锁使用的无超时单消费者通知切换为先登记再阻塞。早到的令牌不进入唤醒服务。已登记的等待者仍以原子字作为判断依据，延迟到下一代的旧唤醒只会导致复查。若工具链新增了未经核对的调用点，构建会中止。默认 `--park standard` 保留原始通知逻辑。

```sh
python3 -B tests/gonative/overlay_paths.py
python3 -B tests/gonative/park.py --race
cargo test --offline -p glenda-build rootfs::tests
```

## 提交和确认的成本

[144 次启动的结果](go-queue.json)来自同一镜像。每种时钟策略分别跑四架构、2/4/8 核、三种队列模式和两轮固定工作量。下表只取本地时钟模式，将 `checked` 的应用吞吐除以 `gate` 的应用吞吐。比值越大越好。

|平台|2 核 JSON|4 核 JSON|8 核 JSON|8 核计算|
|---|---:|---:|---:|---:|
|AMD64|0.97|1.33|1.57|1.15|
|ARM64|1.00|1.21|1.45|1.02|
|RV64|1.12|1.05|1.33|0.94|
|LoongArch64|1.18|1.47|1.38|1.40|

确认的本地返回比例以实际确认数为分母。提交与确认的差额可能包括退出时尚未返回的等待、未收取的响应及进程退出本身。已停住的系统调用还要在每个执行核上逐笔检查提交状态。见[队列核账说明](../../tests/gonative/bench_queue.md)。

[原核续跑](go-resume.json)使用另一张镜像比较 `glenda.native.resume=off` 与 `local`，其他条件相同，48 次启动。四核 JSON 的吞吐比分别为 1.04、1.14、0.63、0.93，顺序同上。收益不一致，保留显式选项。每次续跑都签发新许可，沿用原截止时间，存在竞争者时重新排队。

[服务等待](go-service.json)首轮在每个平台执行三次四核启动。单次样本覆盖自旋、按序自旋和有序中断唤醒，并校验每个 CPU 的请求、持有、等待和唤醒记录。它用于验证交接协议，选择默认值还需检查更多核数、轮次和 CPU 成本。

```sh
python3 -B tests/gonative/compare.py --queues "$GATE" "$LOCAL"
python3 -B tests/gonative/compare.py --resume "$RESUME"
python3 -B tests/gonative/compare.py --service "$SERVICE"
```
