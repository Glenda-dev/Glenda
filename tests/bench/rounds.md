# 三轮单镜像基准回放

[本批摘要](../../docs/implementation/acceptance/b7b50b5aadeb/bench.json)对应 `b7b50b5` 的通用盘。QEMU 11.2.0 TCG，单 vCPU、2 GiB。操作者记录了宿主逻辑 CPU 21 和同期的 I/O、构建负载。串口不能独立证明宿主亲和性或负载。这批数据不能当作独占宿主测量，也不能用于推断版本加速比。

三轮分别按 ARM64、RV64、AMD64 循环左移启动，共九次。每次测 13 项，每项五个计时样本，共 585 个。每项的 `samples_total_ns` 按轮、样本列出累计纳秒数，除以 `operations` 得到每操作纳秒数。先取每次启动五个样本的中位数，再取三次启动中位数的中位数。例如 ARM64 的 4 KiB fdatasync 三轮分别为 607.28、267.68、58.92 ms/次，波动较大。

在原仓库根目录用 Bash 复查私有记录，需保留原路径的镜像、三套只读 Alpine 卷及探针 sysroot，并具备原编译工具链。以下命令重建三份探针并比对摘要，不启动虚拟机。

```bash
set -euo pipefail
python3 -B tests/bench/test_rounds.py
python3 -B tests/bench/rounds.py target/reports/bench36 \
    --image target/selfhost-dev/g36 --host-cpu 21 \
    --revision b7b50b5aadebe64c69b9a794e846cd69b523bb31 |
    cmp - docs/implementation/acceptance/b7b50b5aadeb/bench.json
```

[回放器](rounds.py)复用 [read_boot](compare.py)，逐次核对介质和基线卷摘要、命令、退出状态、串口样本、检查点、空闲计时及环境回收，再比对三轮日志中的顺序和打印值。每次有 21 条 PID 1 启动跟踪和一条退出跟踪，未见失败或 ENOSYS 记录。跟踪范围不覆盖全部系统调用。临时写层已删除，只能核对启动与退出记录中的摘要，不能对其重跑文件系统检查。

## 四架构共盘

带有 rseq 辅助向量的四架构镜像使用 `--loongarch64`。每轮顺序循环左移，确保每种架构在四个启动位置各出现一次。共 16 次启动、1040 个样本。回放检查每次启动的 24 条 PID 1 记录，包括 rseq 特性长度 28 和对齐 32。默认三架构模式保留上文归档的 22 条记录要求。

```bash
set -euo pipefail
out=target/bench/four
mkdir "$out"
arches=(aarch64 riscv64 x86_64 loongarch64)
for n in 1 2 3 4; do
    GLENDA_X86_ACCEL=tcg taskset -c "$CPU" python3 -B tests/bench/guest.py \
        --image "$IMAGE" --output "$out/$n" "${arches[@]}" >"$out/$n.log" 2>&1
    arches=("${arches[@]:1}" "${arches[0]}")
done
python3 -B tests/bench/rounds.py "$out" --loongarch64 --image "$IMAGE" \
    --host-cpu "$CPU" --revision "$REVISION"
```

`CPU` 指可用的单个宿主逻辑 CPU，`IMAGE` 指四架构共盘目录，`REVISION` 是对应工作负载的完整提交号。请另外记录同期宿主负载。单架构的一次运行不能替代四轮记录。
