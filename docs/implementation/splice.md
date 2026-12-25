# 通过管道复制普通文件

## 调用场景

一次只读自举记录抽样看到 ARM64 7 次、AMD64 3 次 splice 返回 ENOSYS，首两个参数均为 fd 0、空偏移。记录未包含调用者和紧随其后的成功调用，不能据此识别具体程序或计算自举提速。本试验在 Alpine Rust 1.100.1-r0 中把管道读端接到 fd 0，用 File、Read::take 和 std::io::copy 复现该模式。只在单独的追踪启动中检查调用序列。

* A 的第一次 512 字节复制收到 ENOSYS，随后执行 read(0) 和 write(4)，各返回 512。同一进程在 8192 字节用例没有再次尝试 splice。
* B 通过 splice(0) 分别返回 512 和 8192。普通读写对照保留。反向文件到管道的 Rust 用例没有触发 splice。反向以及管道间的内核接口由 C 探针直接调用。
* 计时启动关闭完整追踪，A 的唯一一次 ENOSYS 记录发生在预热期间。各项都计入回绕、向管道供数或从管道排空的成本。反向逐次核验数据，正向每组计时后核验整个文件，显式同步位于计时外。

## 语义与范围

Linux persona 实现 AMD64 275、ARM64/RV64 76。沿用内部 UnixFiles 方法 62 的 Linux 专属权能，统一命名为 transfer。该编号与冻结设计中的 F12 独立。每个 fd 先按 Linux int 截断并拒绝负数，然后才组合两个非负 fd 和第 63 位选择器。未给管理服务的有符号方法掩码增加第 63 位。双方的显式偏移按用户内存权限读取和写回。对应管道一侧必须传空偏移；显式偏移不动 dup 共享位置。数据已提交后的偏移写回失败返回 EFAULT，不撤销已完成的传输。

普通 ext4/tmpfs 文件和现有 容量为 8192 字节的流式管道可组合，至少一端必须是管道。同一管道、追加写、无效访问方向、O_PATH 和不支持的标志均拒绝。MOVE/MORE/GIFT 不改变数据所有权。socket、终端和设备没有可在目标失败时安全保留源数据的通用接口，返回 EINVAL，调用方可以回退到常规读写。这一子集不提供 Linux 页槽布局、物理零拷贝、tee 或 vmsplice。

仅 UnixFiles 新获 Communication 7 peek 和 8 consume。UnixFiles 在单次串行服务调用内窥读，成功后只移除已交付的前缀。目标无空间、短写、读端关闭、同管道拒绝时不会丢掉剩余数据。单笔上限为一条管道容量，继续校验数据贷款长度和流代际。没有新增常驻缓冲或跨等待的指针。普通文件复用已映射源的同步和目标更新。阻塞点返回读或写方向，persona 通过既有 UnixWait 注册和取消，允许有一个空字节就短写。O_NONBLOCK 或 SPLICE_F_NONBLOCK 不挂起，失去读端的写产生 SIGPIPE 和 EPIPE。信号中断或重试会重新解析 fd。与已有读写相同，未验证另一线程并发关闭并复用阻塞中的 fd 时的 Linux 开放文件引用语义。

## 实测

基线 A 为 aea25db 加 tmpfs 索引和 copy_file_range 补丁，变更所涉及的文件与 3e1643b 一致。B 在同目录构建并加入本实现。内核、RV64 EFI 和 20 个模块逐字节相同，bindings.json 和模块 2、9、13、17 改变。ARM64、AMD64 两个 PE 文件各有四个字节不同，偏移及各自摘要在[逐轮数据](splice-results.json)中。没有把固件描述为完全相同。

QEMU TCG 单 vCPU、2048 MiB，宿主 CPU 30 每次仅一台本试验 VM，独立临时 Alpine 卷，启动门槛为 MemAvailable 至少 6 GiB。其他自举任务未停止。各架构各两次追踪和四次计时，顺序 A-trace、B-trace、A1、B1、B2、A2，另为 AMD64 补 B3、A3。原 A2 与相同宿主 CPU 上重放旧证据的任务重叠，AMD64 BA2 保留用于说明干扰，不作为收益证据。

下表为每项五轮、每轮 32 次的单次耗时中位数变化百分比，100 × (B/A − 1)，负值代表更快。每四列依次为标准库管道到文件、同方向手动读写、标准库文件到管道、同方向手动读写，顺序与 JSON 中 total_ns 一致。小样本对照用来揭示波动，未做控制项扣减。

| ISA / 配对 | 512 正 | 512 正对照 | 512 反 | 512 反对照 | 8192 正 | 8192 正对照 | 8192 反 | 8192 反对照 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| x86_64 AB1 | -12.1 | 2.6 | -0.0 | -2.1 | -14.9 | -1.7 | -3.1 | 6.0 |
| x86_64 BA2 | -55.5 | -51.6 | -50.4 | -50.8 | -56.2 | -50.6 | -50.9 | -44.6 |
| x86_64 BA3 | -14.7 | -0.5 | 0.3 | 1.5 | -12.7 | 0.7 | 2.0 | 2.1 |
| riscv64 AB1 | -8.2 | 4.2 | 1.2 | 1.2 | -7.9 | 3.6 | -20.0 | -0.3 |
| riscv64 BA2 | -3.2 | 7.2 | 3.3 | 4.9 | -4.6 | -0.9 | -20.3 | -1.1 |
| aarch64 AB1 | -12.6 | -1.5 | -0.0 | 8.6 | -12.8 | -1.5 | -0.1 | 0.2 |
| aarch64 BA2 | -15.6 | -7.3 | 0.8 | -0.7 | -18.5 | -42.1 | -0.5 | -1.2 |

除受干扰的 AMD64 BA2，六对管道到文件标准库用例中，512 字节下降 3.2%–15.6%，8192 字节下降 4.6%–18.5%。AMD64 的补测 BA3 分别下降 14.7% 和 12.7%，同方向手动读写变化为 −0.5% 和 +0.7%。ARM64 BA2 的 8192 字节手动读写也快了 42.1%，超过同组标准库用例的变化，因此该对不能独立证明提速。

控制项也会漂移。例如 RV64 反向标准库复制在两对 8192 字节测试中均快约 20%，但独立追踪显示其未使用 splice，不能把这种变化归因于新系统调用。不能从这组数据推算完整编译或链接的提速。

## 验证和复现

Linux x86_64 7.0.14-15-pve 与 B 的 C 探针覆盖零长度、双向访问、无效 fd 和高位截断、偏移/dup、不可写指针的提交后故障、EOF、空管道和满管道的等待及唤醒、信号中断重试、关闭后循环创建 160 对管道、共享映射、SIGPIPE。对不支持的设备和 socket，B 单独验证 EINVAL 并读回源管道原数据。A 的 C 探针只检查 ENOSYS。宿主服务单测在真实 Communication 上注入目标 ENOSPC、EIO、零返回和短写，检查前缀提交、尾部保留、跨环形边界、陈旧代际、贷款边界和非阻塞等待。三架构另在 B 重放既有 Rust 和 Go 文件复制应用，使用新卷、完整追踪及原 copy_file_range C 探针。

工具链、已验证 Alpine 缓存和通用镜像构建前提同 [文件复制实测](copy-range.md)。对 A 和 B 分别构建 universal 介质目录并设好两个环境变量。以下命令从仓库根目录运行，需使用与本机相符的 CPU 编号。

```bash
set -euo pipefail
export GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local CARGO_NET_OFFLINE=true
go test -count=1 ./services/{executive/resource,management/system,unix/communication,unix/unix-files}/guest
cargo run --offline -q -p glenda-idl -- check
out=$(mktemp -d /tmp/glenda-splice.XXXXXXXX)
clang -std=c11 -Wall -Wextra -Werror -O2 tests/selfhost/splice.c -o "$out/probe"
(cd "$out"; timeout 12 ./probe host)
python3 -B tests/selfhost/range_programs.py --splice --mirror target/selfhost-apk "$out/programs"
python3 -B tests/selfhost/range_programs.py --mirror target/selfhost-apk "$out/range"
run_splice() {
  local arch=$1 run=$2 image=$B
  local opts=()
  if [[ $run == A* ]]; then image=$A; opts+=(--legacy); fi
  if [[ $run == *-trace ]]; then opts+=(--trace); fi
  local args=("$arch" --image "$image" --programs "$out/programs" --output "$out/$arch-$run")
  while (( $(awk '/MemAvailable/{print $2}' /proc/meminfo) < 6291456 )); do sleep 5; done
  taskset -c 30 python3 -B tests/selfhost/splice.py "${args[@]}" "${opts[@]}"
  python3 -B tests/selfhost/splice.py "${args[@]}" "${opts[@]}" --replay
}
for arch in x86_64 riscv64 aarch64; do
  for run in A-trace B-trace A1 B1 B2 A2; do run_splice "$arch" "$run"; done
done
for run in B3 A3; do run_splice x86_64 "$run"; done
for arch in x86_64 riscv64 aarch64; do
  taskset -c 30 python3 -B tests/selfhost/range.py "$arch" --image "$B" \
    --programs "$out/range" --output "$out/$arch-range" --trace
done
```

使用同一参数加 --replay 时不启动新 VM。它重编 C 程序，核对引导参数、输入和记录摘要、命令状态、样本完整性、追踪中的读取与回退及等待记录。原始运行在来宾退出后执行 e2fsck -fn 并释放临时卷，离线回放只能复核检查结果与摘要。
