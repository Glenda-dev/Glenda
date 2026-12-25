# 内核机制宿主微基准

从仓库根目录运行。需要 Linux、Bash、taskset、awk 和 rustup 的 nightly 工具链。

```sh
tests/bench/core.sh
```

脚本默认取进程允许列表中的首个 CPU，也可用 `CPU=31 tests/bench/core.sh` 指定。传入名称子串可过滤基准，例如 `tests/bench/core.sh nanos`。每次调用覆盖 `target/bench/core/` 中的编译器信息和三份运行日志。要快速重跑断言，可执行 `target/bench/core/bench --test-threads=1`。

脚本用 `rustc +nightly --edition=2024 -O` 将当前 `kernel/core/src/lib.rs` 编为宿主 rlib，再链接 [基准程序](../../tests/bench/core.rs)。只有基准程序启用 `feature(test)`，使用 `#[bench]` 和 `test::Bencher`。不依赖 Cargo 镜像构建。编译和基准均绑定同一逻辑 CPU，测试串行执行。

生产路径也使用这套编译器。实际实现里，[ClockScale](../../kernel/core/src/clock.rs)用 `NonZeroU64` 保存已核准的频率，启动时识别整数纳秒周期，对非常规频率保留 `cold_path` 和精确全宽运算。[启动记录](../../kernel/core/src/boot.rs)及 [IPC](../../kernel/core/src/ipc.rs) 使用固定长度的 `as_chunks` 和 `as_chunks_mut` 处理已校验的缓冲。[浮点上下文](../../kernel/arch/src/resident.rs)直接通过 `as_flattened` 和 `as_flattened_mut` 在控制页与寄存器数组之间复制。下列基准没有逐项隔离这些 API 的成本。

内核另有一组[用户页内复制实验](usercopy-bench.md)，使用两个实际的目标内核和动态 musl 工作负载。在 x86_64 宿主开启 nightly 的 AddressSanitizer、未定义行为运行时检查及溢出检查后，四个包的 47 项测试通过。运行时检查只覆盖实际执行的路径。

```sh
RUSTFLAGS='-Zsanitizer=address -Zub-checks=yes -Coverflow-checks=yes' \
  cargo +nightly test --locked --target x86_64-unknown-linux-gnu \
    --target-dir target/asan -p glenda-arch -p glenda-core \
    -p glenda-go-runtime -p glenda-module --tests
```

## 读取结果

每次启动新进程，由 libtest 自行校准采样次数。下表每行取三个进程报告的 ns/iter 的中位数。一次 iter 是一批，末列除以批量得到每次操作的平均成本。宿主为 x86_64 Intel Xeon E5-2696 v3，逻辑 CPU 31，rustc 1.103.0-nightly (9431e4e32)，LLVM 23.1.8。

| 基准 | 每批次数 | 中位数 ns/批 | ns/次 |
|---|---:|---:|---:|
| `derived_16` | 1024 | 7109.56 | 6.94 |
| `derived_256` | 1024 | 12824.98 | 12.52 |
| `divide_10mhz` | 1024 | 13792.75 | 13.47 |
| `divide_24mhz` | 1024 | 13682.72 | 13.36 |
| `ipc_round_trip` | 64 | 14787.38 | 231.05 |
| `nanos_10mhz` | 1024 | 1048.73 | 1.02 |
| `nanos_24mhz` | 1024 | 14183.83 | 13.85 |
| `revoked_256` | 1024 | 10771.28 | 10.52 |
| `root_16` | 1024 | 5313.93 | 5.19 |
| `root_256` | 1024 | 5198.99 | 5.08 |
| `stale_half_16` | 1024 | 3228.44 | 3.15 |
| `stale_half_256` | 1024 | 3137.37 | 3.06 |

10 MHz 的整周期乘法路径明显节省时间。24 MHz 仍走全宽除法，耗时略高于直接计算。第一轮 IPC 的 libtest 波动值达到 ±9847.71 ns/批，不能把小幅差异视为稳定收益。

## 测量范围

- 时钟使用 10 MHz（每 tick 100 ns）和 24 MHz（每 tick 125/3 ns）。预先构造 ClockScale，使用 black_box 隐藏频率和输入数组，逐项消费返回值。divide 使用 u128 乘除、向下取整并饱和到 u64。计时前核对整批输入、零值、秒边界、饱和临界点和 u64 最大值。计时只用未饱和的递增序列，不包含读取硬件计数器。
- CSpace 预先安装根句柄，按固定种子生成查找序列并逐项核对对象 ID 或错误码。16 槽派生一层，256 槽派生四层。stale_half 交替使用有效句柄与同槽错误代际，revoked 撤销四层派生链的根。计时包含结果累加，排除安装、派生和撤销本身。
- IPC 使用 16 槽 Channel，单个在途请求，空载荷。每批重复 64 次 submit、take、reply、completion、ack，跨越四圈。计时包含生成 cookie、读取回复 ID 和核验状态与完成记录。没有跨核调度、系统调用或用户态内存映射。
- 数据反映热点缓存下的宿主代码，也包含循环和编译器屏障成本。固定 CPU 仍会受到频率和其他负载影响。不能据此推算 AArch64、RISC-V 来宾性能或 Alpine 整机吞吐量。

## 未合入的分支提示

另一次独立 A/B 实验在 Space::resolve 中用 nightly 的 likely 标记代际相等，用 unlikely 标记节点已关闭。相同宿主与编译器下，每组使用 8192 个固定种子输入，每批遍历 128 次，预热三对后按 AB/BA 交替计时 40 对。两版各通过 32 项内核测试，逐项核对完整 View 或错误码，逐批比对校验值。

按配对耗时变化率中位数，16 槽根句柄和一层派生分别减少 12.64% 和 18.67%，但随机约一半代际错误时增加 24.00%。256 槽根句柄增加 0.48%，四层派生增加 0.01%。收益随容量和输入分布变化，缺少目标机收益证据，因此保留原实现。该实验的随机失效序列和批量与上表不同，脚本只测当前源码。

## 非整数时钟周期实验

另一组隔离实验用最大公约数约分时钟倍率。在 64 位乘法可容纳时直接计算，溢出时回退到精确的 128 位运算。两个候选分别通过 720 万组双向换算及边界对照和 32 项核心测试。下表取 CPU 31 上同批四轮计时的中位数，单位为 ns/次。

| 结构 | 10 MHz | 24 MHz |
| --- | ---: | ---: |
| 当前实现，16 字节 | 1.021 | 13.832 |
| 频率和约分比例，24 字节 | 1.228 | 12.617 |
| 只存约分比例，16 字节 | 1.282 | 12.146 |

两项改动在 24 MHz 下减少了 8.8% 和 12.2% 的耗时，同时在常用的 10 MHz 路径增加了 20.3% 和 25.6%。因此保留现有 `ClockScale` 的整数周期乘法和非整数周期全宽转换。实验源码与测量在本机 `target/clock-trial/`。
