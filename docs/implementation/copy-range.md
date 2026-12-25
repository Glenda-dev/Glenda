# Linux 普通文件复制实测

四份自举记录的一次截面中，copy_file_range 返回 ENOSYS 共 987 次（ARM64 975 次，AMD64 12 次），splice 共 9 次。记录不足以识别每个调用者或推算完整构建提速。这里让原版标准库自行选择路径，在 Glenda 上实测复制文件的开销。

## 范围

Linux persona 接受 AMD64 326、ARM64 和 RV64 285。UnixFiles 的内部 wire 62 仅授权给 Linux persona，与冻结的 F12 transfer 概念编号分别管理。低、高 32 位依次为输入和输出 fd，两个偏移各用全 1 表示隐式位置，显式负偏移在 persona 拒绝。没有增加用户直接访问文件系统或数据贷款的能力。sendfile 保持原状，未新增 splice 或 tee。

UnixFiles 在同一请求内对同卷普通文件执行定位读写，沿用 ext4 和 tmpfs 及现有映射同步路径。校验描述符、方向、O_PATH、O_APPEND、只读卷、跨卷和偏移溢出。同 inode（包括硬链接和 bind 别名）先按源 EOF 裁剪并检查整个请求的重叠，再限制到一次数据贷款的容量（当前 4 MiB）。读写仍有内存复制，不保证稀疏布局。短写只按已提交量推进，dup 共享隐式位置。显式位置的末尾写回发生 EFAULT 时，仍尝试另一位置，已完成的数据和隐式位置不会回滚。沿用既有映射可见性和持久化规则，未验证并发改卷、断电恢复和所有 Linux 文件系统组合。

## 证据

A 为 aea25db 加同一份 tmpfs 索引改动，B 仅叠加本实现，在相同目录分别构建。对照三份 EFI、kernel、24 个模块和 bindings.json，仅 m0000009.fat、m0000013.fat、m0000017.fat 和 bindings.json 不同。QEMU TCG，单 vCPU，2048 MiB，CPU 30，每次复制独立 Alpine 小卷。先各自单独追踪一次，再依 A1 B1 B2 A2 顺序各跑四次，合计 18 次，全部正常退出且 e2fsck 通过。

独立追踪中，A 的两个 Rust 接口遇到 ENOSYS 后均切换到 sendfile，Go 对 256 KiB 执行八对 32 KiB 读写。B 均经 copy_file_range 完成，每次复制后可见一次返回 0 的 EOF 探测。计时关闭完整追踪，A 每次启动仍有 Rust 2 条和 Go 242 条 ENOSYS 串口记录，B 均为 0。减少诊断输出计入收益，不能据此单独估计数据通路提速。

每格为配对耗时变化百分比 100 × (B/A − 1)，负值更快。每项预热一次，然后各取五轮每次操作耗时中位数。4 KiB 每轮 40 次，256 KiB 每轮 8 次。Rust path 是 std::fs::copy，涵盖按路径打开和元数据处理。Rust io 是 std::io::copy，Go 为 io.Copy，两者重复使用文件并回绕。写对照走同程序的回绕和普通写。每组计时后逐字节核验，显式同步在计时外。详见 [逐轮总纳秒、调用结果与摘要](copy-range-results.json)，total_ns 顺序对应 cases。

| ISA / 配对 | Rust path 4K | Rust io 4K | Rust 写 4K | Rust path 256K | Rust io 256K | Rust 写 256K | Go 4K | Go 写 4K | Go 256K | Go 写 256K |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| x86_64 AB | -5.2 | -3.9 | -3.8 | -12.8 | -9.8 | -0.5 | -76.4 | -1.0 | -83.8 | -9.0 |
| x86_64 BA | 3.2 | 2.6 | -0.5 | 1.7 | -1.1 | -0.9 | -76.9 | 12.9 | -84.2 | 18.6 |
| riscv64 AB | -4.5 | -3.1 | 3.7 | 0.0 | -8.3 | -3.2 | -88.0 | -5.9 | -87.4 | 7.2 |
| riscv64 BA | -5.5 | -6.1 | -1.6 | -4.8 | -7.1 | -1.7 | -88.2 | -0.4 | -88.3 | -4.3 |
| aarch64 AB | -4.6 | -13.6 | -14.8 | -39.2 | -45.3 | -40.4 | -78.1 | -12.5 | -86.6 | 1.7 |
| aarch64 BA | -0.4 | -1.3 | 1.6 | 9.0 | -1.0 | 4.3 | -67.9 | 26.9 | -83.1 | -20.2 |

Go 六对均有明显收益。Rust 已有高效回退，AMD64 BA 的 4 KiB path 和 io 分别退化 3.2% 和 2.6%，ARM64 BA 的 256 KiB path 退化 9.0%。ARM64 AB 同规模普通写也快了 40.4%，同机其他任务未隔离。每架构只有两对，不能确认 Rust 有稳定收益。

## 复验

使用已备齐 target/alpine 各架构 source、probe-sysroot、system.ext4、packages 及 target/selfhost-apk 的 Linux x86_64 环境。需要 bwrap、clang、lld、Go、QEMU 及 Alpine 测试工具。程序构建先核对归档、清单及包签名，在独立环境运行 Alpine Rust 1.100.1-r0，使用各目标标准库及 libgcc 15.2.0-r9。Go 用宿主本地工具链交叉构建，来宾 GOMAXPROCS=1。两次执行下列 media 构建后分别保存输出目录为 A 和 B，路径由环境变量传入。

```bash
export GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local CARGO_NET_OFFLINE=true
export GLENDA_LLGO_REV=$(cat target/host/llgo/revision)
cargo run --offline -q -p glenda-idl -- check
go test -count=1 ./services/{executive/resource,management/system,unix/unix-files}/guest
GLENDA_BUILD_JOBS=3 CARGO_BUILD_JOBS=3 GOMAXPROCS=3 cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine
```

Linux 宿主差分使用 7.0.14-15-pve 的 /tmp 与独立 /dev/shm 挂载。B 和宿主检查错误路径、隐式与显式偏移组合、重复描述符、指针故障、共享映射、贷款边界和跨设备。A 的 C 探针仅检查 ENOSYS。Go 单测另覆盖短写、零进度、空间不足、只读卷及 tmpfs 卷隔离。

```bash
set -euo pipefail
out=$(mktemp -d /tmp/glenda-copy.XXXXXXXX)
clang -std=c11 -Wall -Wextra -Werror -O2 tests/selfhost/range.c -o "$out/compare"
(cd "$out"; ./compare host)
python3 -B tests/selfhost/range_programs.py --mirror target/selfhost-apk "$out/programs"
for arch in x86_64 riscv64 aarch64; do
  for run in A-trace B-trace A1 B1 B2 A2; do
    opts=()
    case "$run" in
      A*) image="$A"; opts+=(--legacy);;
      B*) image="$B";;
    esac
    [[ "$run" != *-trace ]] || opts+=(--trace)
    args=("$arch" --image "$image" --programs "$out/programs" --output "$out/$arch-$run")
    taskset -c 30 python3 -B tests/selfhost/range.py "${args[@]}" "${opts[@]}"
    python3 -B tests/selfhost/range.py "${args[@]}" "${opts[@]}" --replay
  done
done
```

回放使用原有输出目录和相同工具链，重编 C 探针，核对输入、镜像、启动参数、命令边界、结果、样本顺序、调用轨迹和检查日志摘要。临时根卷已丢弃，回放无法重新运行该卷的 e2fsck。此次 AMD64 先做 B 追踪再做 A 追踪，计时顺序相同。
