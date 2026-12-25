# 常驻服务宿主微基准与回归

2026-12-25 UTC 在 Linux 7.0.14-15-pve、Xeon E5-2696 v3 @ 2.30 GHz、Go 1.27.5-X:nodwarf5 linux/amd64 上测量。宿主 Go 直接调用服务，网关由测试模拟。RV64 和 AArch64 仅选择 Alpine 根盘与 ABI。结果不含目标指令执行、服务栈切换、QEMU 或实际 VirtIO 传输，不能据此比较两种 CPU 或推算来宾性能。

基准进程绑定逻辑 CPU 47，单个 Go 逻辑处理器，逐包执行。宿主未独占，部分时间其他核同时运行回归。每项五轮，目标每轮 250 ms。表中为每轮平均耗时的**中位数（最小值–最大值）**，单位 ns/op。范围反映轮间波动，不能解释为单请求尾延迟。25 项共 125 个样本均报告 **0 B/op、0 allocs/op**，不含镜像、预分配缓冲和其他准备工作占用的内存。

## 文件与存储服务

| 操作 | RV64 输入 | AArch64 输入 |
| --- | ---: | ---: |
| LookupSymlink | 8181（8159–8371） | 8151（8147–8156） |
| Read64KiB | 4097（4083–4125） | 3831（3829–3861） |
| Overwrite64KiB | 14797（14763–14868） | 14655（14649–14674） |
| Readdir | 1462（1460–1464） | 1467（1464–1467） |
| PipeRoundTrip4KiB | 1033（1032–1043） | 1034（1033–1062） |
| DupSeekClose | 47.34（47.27–47.62） | 47.27（47.23–47.32） |
| CountedAdmission | 9.02（9.011–9.034） | 9.026（9.019–9.041） |
| DirtyAdmission | 1152（1151–1163） | 1153（1151–1165） |

下列结果按 RV64、AArch64 输入顺序列出，吞吐量按中位耗时换算。

- 在 BusyBox 前 512 KiB 循环读取，分别为 15255.1、16314.3 MiB/s。反复覆盖已分配的 64 KiB，分别为 4223.8、4264.8 MiB/s。两项都在进程内存盘上执行，不含日志同步。
- 管道每次写入再读回 4 KiB，只计一次载荷，分别为 3781.5、3777.8 MiB/s。
- 七个脏块时，扫描位图的耗时均约为读取授权计数的 128 倍。两者经不同包装入口，仅测低于阈值的检查，未计入维护计数及提交前复核。详见[文件服务基准](service-bench.md)。

与同日原始基线（`target/host-perf/bench.log`）相比，跟随符号链接的中位耗时分别下降 58.8%、58.4%，读目录下降 66.3%、66.4%，64 KiB 读下降 66.2%、68.4%，覆盖写下降 36.5%、37.3%。20 个同名项目中有 4 项中位耗时上升，最大增幅为 BootPolicy（1697 → 1707 ns，+0.6%）。

上一轮尚无目录快照（`target/host-perf-release/current.log`），跟随符号链接为 19791、19675 ns，读目录为 4358、4362 ns。该轮 64 KiB 读已达到 3873、3901 ns，本轮 RV64 输入反而增加 5.8%。各批未交替运行，版本与宿主负载均可能影响结果，不能将历史差值全部归因于快照。单因素实验见[文件服务基准](service-bench.md)。

## 目录叶块校验

`BenchmarkDirectoryCRC` 在内存中循环校验预先构造的有效目录块，排除路径查找和 I/O。快照最多容纳两个叶块。这里的冷热仅指快照能否复用，未清空宿主 CPU 缓存或文件缓存。

| 子项 | 访问模式 | ns/op |
| --- | --- | ---: |
| same | 热，重复同一块 | 388.4（384.1–407.9） |
| pair | 热，两块交替 | 392.1（389.6–395.3） |
| rotate | 冷，三块轮转，持续淘汰 | 3391（3390–3399） |
| walk | 冷，顺序循环 128 块 | 3358（3354–3394） |

热路径包含预热过程，冷路径包含校验与快照替换。walk 还扩大了源数据的工作集。四组均使用当前实现，冷热之比不能作为相对旧实现的加速倍数。

另对 RV64 输入分别采集目标时长 2 秒的宿主 CPU 轮廓。根据 `LookupSymlink.txt` 和 `Overwrite64KiB.txt`，跟随 `/bin/sh` 和覆盖写时，ext4 的 `region.softwareCRC` 自身分别占 CPU 样本的 37.82%、76.13%。查找时 `region.validLeaf` 自身占 20.59%，覆盖写时 `runtime.memmove` 自身占 17.28%。采样占比不能直接换算为可节省的时间。

## 其他基准

| 操作 | ns/op | 每轮循环体中的工作 |
| --- | ---: | --- |
| PageLease | 519.7（516.3–583.3） | 批量租用并归还 64 页 |
| BootPolicy | 1707（1702–1712） | RV64 设备窗口，启动授权、绑定块与网卡、发布、回收 |
| FilterSleeping | 525.8（525.7–527） | 模拟读钟，筛选 64 个尚未到期的睡眠槽 |
| Sync4K | 39318（38946–39906） | 覆盖 4 KiB 并同步，清除恢复标志（操作 2） |
| MountedSync4K | 35207（34699–35317） | 覆盖 4 KiB 并同步，保持挂载状态（操作 4） |

两项[日志同步](journal-performance.md)均使用宿主 `/tmp`（tmpfs）上的临时 ext4 镜像，计时排除建盘、首次分配、事后文件系统与内容检查。每轮 Sync4K 调用驱动 16 次，其中 6 次为宿主文件 Sync。MountedSync4K 每轮调用 13 次，其中 5 次为 Sync，最终操作 2 在计时外执行。两者每轮结束时的恢复状态不同。tmpfs 上的 Sync 不反映物理介质持久化延迟，两项也不能与内存盘 64 KiB 覆盖写直接比较。

原始基线仅有 Sync4K，中位耗时为 46331 ns，本轮同名项低 15.1%。MountedSync4K 未在原始基线中测量。`target/regression/go-release.log` 另按每轮固定 1000 次操作复测五轮，两项中位耗时分别为 38440、34572 ns，未并入上表。

## 回归与复现

据 `target/regression/go-release.log`，`go vet ./...` 通过。默认构建的 Go 竞态检查通过 28 个有测试的包，共 70 个顶层测试。另 6 个包没有包内测试。指定 glendaguest 后仅对 guestfiles 运行 TestFSOps 和 TestOrphanReplay，两项通过。两批合计通过 72 次顶层测试，按执行次数统计。两批均无跳过，未报告数据竞争，覆盖范围限于实际执行的宿主路径。

CTest 的 virtio-block 和 virtio-transport 均通过。AArch64 与 RV64 两个 QEMU 设备模型均通过块读写、刷新、256 MiB 回读、复位和私盘核验，以及网卡双向各 260 帧、队列回绕和复位。两组 qtest 均由宿主驱动操作设备。块测试暂停虚拟 CPU，网卡测试为让后端投递帧，仅让虚拟 CPU 执行原地跳转。

在仓库根目录执行。需准备两份 `target/alpine/<arch>/base.ext4`，缺失时部分测试会跳过。按宿主可用 CPU 调整亲和性。本轮宿主基准日志和轮廓保存在 `target/host-perf-candidate/`。表格取自 `current.log`，`current.sha` 所列 149 项（147 个 Go 源码路径，含一个符号链接，以及 `go.mod`、`go.sum`）记录了测量时的 SHA-256，后续变动见文末。符号链接按目标文件内容校验，摘要未包含根盘。以下命令可在复测前记录输入。

```bash
d="$PWD/target/host-perf-repro"
mkdir -p "$d"
export GLENDA_REQUIRE_ALPINE=1 GOPROXY=off GOTOOLCHAIN=local GOSUMDB=off GOWORK=off
find services tests interfaces -name '*.go' | LC_ALL=C sort | xargs sha256sum > "$d/current.sha"
sha256sum go.mod go.sum >> "$d/current.sha"
sha256sum target/alpine/{riscv64,aarch64}/base.ext4
taskset -c 47 go test -mod=readonly -p 1 ./services/... ./tests/... -run '^$' -bench . -cpu=1 -benchmem -benchtime=250ms -count=5 > "$d/current.log" 2>&1
for op in LookupSymlink Overwrite64KiB; do
    taskset -c 47 go test -mod=readonly ./tests/guestfiles -cpu=1 -run '^$' -bench "^BenchmarkServices$/^riscv64$/^$op$" -benchtime=2s -o "$d/files.test" -cpuprofile "$d/$op.prof"
    go tool pprof -top "$d/files.test" "$d/$op.prof" > "$d/$op.txt"
done
sha256sum -c "$d/current.sha"
export GORACE=atexit_sleep_ms=0
go vet ./...
go test -race -mod=readonly -count=1 -v ./services/... ./tests/...
go test -race -mod=readonly -count=1 -v -tags glendaguest ./tests/guestfiles
go test -mod=readonly -cpu=1 ./tests/guestjournal -run '^$' -bench 'Benchmark(Mounted)?Sync4K' -count=5 -benchtime=1000x -benchmem
cmake -S . -B "$d/cmake"
cmake --build "$d/cmake" -j2
ctest --test-dir "$d/cmake" --output-on-failure
taskset -c 25-26 python3 tests/virtio/device/run.py
taskset -c 25-26 python3 tests/guestnetdriver/qtest.py
```

## 测量后源码核对

按上文方法重新生成清单并与 `target/host-perf-candidate/current.sha` 比较，149 个路径中有 148 项摘要一致，唯一变化是 `services/persona/linux/guest/syscall.go`（SHA-256 前缀从 `338ba6d0a5c3` 变为 `7eb0cc01c1a2`）。该文件新增了终端设置成功后的 ECHO 跟踪事件 1014，仅在 `traceAll && in == 36 && r == 0` 时记录。

按下列命令核对，产出 25 项基准的六个包及其测试依赖中均无 `glenda/services/persona/linux/guest`。默认构建将 `syscall.go` 列入 `IgnoredGoFiles`，启用 `glendaguest` 后才列入 `GoFiles`。因此保留原始测量和摘要。此核对只说明该改动未进入宿主基准，也未进入两次 CPU 采样所用的 guestfiles 测试程序。带标签构建的行为需单独验证。

```bash
candidate=target/host-perf-candidate
diff -u "$candidate/current.sha" "$d/current.sha"
go list -mod=readonly -deps -test -f '{{.ImportPath}}' $(awk '/^pkg:/{print $2}' "$candidate/current.log") |
    grep -E 'persona/linux/guest|\.test$'
go list -mod=readonly -f '{{.IgnoredGoFiles}}' ./services/persona/linux/guest
go list -mod=readonly -tags glendaguest -f '{{.GoFiles}}' ./services/persona/linux/guest
```

变更后再次运行 `go vet ./...` 以及[宿主测试命令](../../README.md#diagnostics-and-other-checks)中的两条 `go test -race`，加上 `-count=1 -v` 禁用测试结果缓存并逐项记录。两种构建配置累计 72 次测试通过，无跳过或数据竞争报告，同一测试可以分别在两种配置运行。记录位于本机 `target/regression/go-protected.log`。事件 1014 的实际生产与消费另外由[双架构登录验收](alpine.md)覆盖。

## 交付源码复测

在包含 ECHO 事件的源码上按同一命令再次测量 25 项。[复测数据](host-results.json)记录每轮迭代数、耗时、两份根盘摘要和原始日志摘要。125 个样本均为 0 B/op 和 0 allocs/op。测试前后核对了 149 项输入文件与两份根盘。原始数据位于本机 `target/host-perf-half/`。

| 操作 | RV64 输入，ns/op | ARM64 输入，ns/op |
| --- | ---: | ---: |
| LookupSymlink | 8178 | 8151 |
| Read64KiB | 3866 | 3876 |
| Overwrite64KiB | 14702 | 14800 |
| Readdir | 1464 | 1465 |
| PipeRoundTrip4KiB | 1064 | 1071 |

完整同步与挂载同步中位数为 39,540 和 35,445 ns/op。与上文的宿主测量相比，变化最大的是 RV64 输入的 64 KiB 读（−5.6%）与 ARM64 输入的管道往返（+3.6%）。复测时其他核在运行 QEMU。两批使用相同的服务实现，差值可帮助判断测量波动。
