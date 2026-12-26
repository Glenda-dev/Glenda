# 三架构文件元数据与目录读取

两项实验都以 [dc930ce](https://github.com/Glenda-dev/Glenda/commit/dc930ce43e3902f3cc551e9855db998d5d3641e3) 为基线，每个候选只覆盖该项的 Linux persona 源码。两次基线构建的 GPT 盘 SHA-256 相同，均为 `1fe7a1bc77bd086f918fc0df6fbfadd62ad090546c6345e8b8e45dce4a0ac965`。逐文件比较显示，两个候选各自仅改变三个 linux-persona ELF、对应的 `m0000009.fat`、`boot.index` 和 `glenda.img`。不能将两项加速比相乘。

测试使用 QEMU TCG、一个 vCPU、2048 MiB 来宾内存、Alpine 3.25.1 及独立的 tmpfs 支持的 ext4 镜像。每批在每架构交替启动 AB、BA、AB、BA，每次开机记录五个样本。表中数值先取每次启动的中位数，再对同一侧的启动中位数取中位数。计时来自来宾 CLOCK_MONOTONIC。逻辑 CPU 未独占，宿主同时在运行来宾内源码构建。以下数据不代表物理机、KVM 或真实持久存储延迟。

## stat、fstat 和 statx

[实现](../../services/persona/linux/guest/stat.go)只取得一次页对齐的服务借用区，用字宽存储清零和填写结构。用户缓冲区仍经过检查复制，允许未对齐地址。内部借用区为空或未对齐时返回 EFAULT。[布局测试](../../services/persona/linux/guest/stat_test.go)逐字节核对三种长度的结构、负时间、设备号、保留字段和两侧边界。单模块编译时 ARM64、RV64、AMD64 的 .text 分别减少 4964、4268、5104 字节，.bss 不变。

[24 次开机与 13 项操作](persona-stat.json)固定在宿主 CPU 21。下表以微秒每次表示基线与候选，最后一列给出全部 13 项的等权几何平均加速比。

| 架构 | fstat | stat_symlink | getpid 对照 | 全部操作 |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 109.18 → 83.78 | 282.71 → 255.49 | 40.14 → 40.95 | 1.023× |
| RV64 | 57.44 → 31.26 | 179.58 → 151.90 | 9.76 → 9.93 | 1.063× |
| AMD64 | 105.01 → 75.86 | 240.37 → 212.60 | 39.75 → 40.17 | 1.027× |

改善集中在两项需要编码文件属性的操作。其他工作负载有双向波动，其中 AMD64 的 fork_exec_wait 比值为 0.936×。本批对照无法将该波动归因于单一原因。

## getdents64

[目录操作](../../services/persona/linux/guest/dents.go)在一次系统调用内最多交付八条记录。UnixFiles 仍按条目解析。成功前缀以服务返回的 d_off 记账，复制出错时恢复对应的共享位置。接近用户页末尾时提前返回有效前缀。保存并恢复游标的前提是常驻服务串行处理本次调用。

使用[同一动态探针](../../tests/selfhost/dents.c)检查短缓冲区、空指针、非法描述符、255 字节文件名、EOF、页边界、共享位置、重命名和删除。第一版对照后发现原有代码没有按 Linux ABI 将 fd 和 count 缩窄至 32 位。下表只使用修正后的[第一批](persona-dents-final.json)与[复测批](persona-dents-repeat.json)，分别固定在 CPU 15、21。两批共 48 次独立引导。每次启动的十二个复制故障中，基线全部推进了游标，候选均未推进。

每个计时样本扫描八遍目录，包括读取 EOF。ext4 的 /bin 合计返回 720 项，系统调用从 728 降至 104 次。tmpfs 合计返回 528 项，从 536 降至 80 次。表中为合并两批后的每项微秒数，最后两列是候选耗时更低的配对数。

| 架构 | ext4 | tmpfs | ext4 配对 | tmpfs 配对 |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 109.04 → 40.89 | 68.77 → 17.88 | 8/8 | 8/8 |
| RV64 | 44.24 → 22.72 | 15.06 → 7.01 | 6/8 | 6/8 |
| AMD64 | 96.75 → 29.65 | 64.84 → 15.57 | 8/8 | 8/8 |

RV64 首批 ext4 候选的开机中位数范围为 21.86–54.45 微秒。换 CPU 后重复完整矩阵，保留首批全部记录。两批相同架构的探针摘要、目录数量、镜像和参数宽度结果相同。

## 重建与回放

在具备[构建依赖](../../README.md#host-setup)的仓库根目录，分别用 `git archive dc930ce` 导出三个独立目录。保留一个基线。在第二个目录从 `781b3cb` 覆盖 `services/persona/linux/guest/{fsops,stat,stat_test,x86_wire}.go`，第三个从 `4b2a851` 覆盖同目录的 `syscall.go` 与 `dents.go`。三个目录使用相同工具链、固定 LLGo 修订和同一开发签名目录，分别执行 `cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine`。开发签名输入保持私有。更换密钥将改变盘摘要。

让 BASE、STAT、DENTS 分别指向三份 `target/image/glenda-alpine/release/universal` 的绝对路径。以下命令在当前仓库根目录使用相同的基线根卷与探针工具链。使用可用的逻辑 CPU 和新的输出目录。

```sh
set -eu
umask 077
OUT=$(mktemp -d /tmp/glenda-persona-XXXXXXXX)
taskset -c 21 python3 -B tests/bench/compare.py --repetitions 4 \
    --before "$BASE" --after "$STAT" --output "$OUT/stat" aarch64 riscv64 x86_64
python3 -B tests/bench/replay.py "$OUT/stat" --before "$BASE" --after "$STAT" > "$OUT/stat.json"
for cpu in 15 21; do
    taskset -c "$cpu" python3 -B tests/selfhost/dents.py --run "$OUT/dents-$cpu" \
        --baseline "$BASE" --candidate "$DENTS" > "$OUT/dents-$cpu.json"
    python3 -B tests/selfhost/dents.py "$OUT/dents-$cpu" --baseline "$BASE" \
        --candidate "$DENTS" | cmp - "$OUT/dents-$cpu.json"
done
```
