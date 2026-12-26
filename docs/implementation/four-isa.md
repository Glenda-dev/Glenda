# 四架构共盘验证

从 GitHub 的 `next` 分支重新克隆 [d3baa1c](https://github.com/Glenda-dev/Glenda/commit/d3baa1c0bb703cc9d2f9b1d5939e190b4f29eabe) 后，使用四个 UEFI 加载器、一份内核 FatELF 和 24 份服务及驱动 FatELF 制作通用镜像。四台虚拟机都使用 QEMU 11.2.0 TCG、一个虚拟 CPU、2 GiB 内存和自己的 Alpine 3.25.1 系统卷副本。

| 平台 | 主验收 | 补测 | 系统调用返回记录 | `sleep 3` 宿主单核占用中位数 |
| --- | ---: | ---: | ---: | ---: |
| ARM64 | 21/21 | 10/10 | 267,114 | 4.40% |
| RV64 | 21/21 | 10/10 | 265,740 | 3.60% |
| AMD64 | 21/21 | 10/10 | 268,977 | 5.65% |
| LoongArch64 | 21/21 | 10/10 | 264,553 | 99.85% |

[主验收](acceptance/d3baa1c0bb70/main-public.json)覆盖系统服务、日志恢复、两类联网安装、安装中断、依赖错误和磁盘写满。共记录 1,066,384 次系统调用返回，包含预期错误。[补测](acceptance/d3baa1c0bb70/supplement-public.json)覆盖线程上下文、地址转换、向量寄存器、错误绑定、异常介质拒绝和已确认检查点恢复。重新核对原始串口、签名与摘要后，两份结果都与首次生成的文件逐字一致。

[性能记录](acceptance/d3baa1c0bb70/bench.json)使用同一启动镜像。四轮轮换启动顺序，16 次启动各测 13 项负载，每项采样 5 次，共 1,040 个样本、528 次检查点与 2,656 次屏障。宿主同时运行独立的源码编译任务。表中数据只描述本机模拟环境。

## LoongArch64 空闲等待

上表记录了修复前的忙等。后续对照使用两张只在 LoongArch64 定时器等待实现上有差异的本地开发镜像。两边都启用本地单次定时器。新实现进入 `IDLE`，保留已到期检查和待处理中断检查，唤醒后停止并确认定时器。相关语义可查阅 [LoongArch 架构手册](https://loongson.github.io/LoongArch-Documentation/LoongArch-Vol1-EN.html)及 [QEMU 的 LoongArch CPU 实现](https://github.com/qemu/qemu/blob/master/target/loongarch/cpu.c)。

[三轮交替对照](loongarch64-idle.json)固定宿主逻辑 CPU 39，使用同一 `la464`、同一根卷和相同的动态 musl 程序。QEMU 执行来宾 `sleep 3` 的单核占用从 99.84%、99.87%、100.10% 降至 3.60%、3.28%、3.60%。中位数下降 96.27 个百分点。13 项工作负载的几何平均速度比为 0.999，样本不足以说明吞吐量有变化。占用率由进程 CPU 计数和实测墙钟间隔计算，计数粒度为 10 ms，个别结果可略高于 100%。

在本机保留的对照目录上可独立回放。重跑时使用全新的输出目录，分别指定两张待比较的共盘。

```sh
python3 -B tests/bench/replay.py target/reports/idle41A \
    --before target/selfhost-dev/cmd40q20 --after target/selfhost-dev/cmd40q21 \
    --only loongarch64
```

## 原生用户 IPC

[原生 IPC 报告](ipc-four.json)使用专门的发行配置。两个非特权程序交换消息，内核按原生计数器记录间隔。每架构各 4 次启动，每次检查 584 次交付、512 个计时间隔，合计 9,344 次交付和 8,192 个计时间隔。表中取每次启动 P50 的中位数，单位为微秒。

| 平台 | Short | Call |
| --- | ---: | ---: |
| ARM64 | 56.38 | 64.14 |
| RV64 | 52.65 | 60.50 |
| AMD64 | 90.70 | 96.77 |
| LoongArch64 | 69.53 | 78.87 |

这是原生 IPC 调用路径的测量。Linux 应用开销和服务端真实工作量另见上面的来宾负载。复验工具会从 ESP 读取各架构切片，核对平台信息及逐次采样。

```sh
cargo xtask --offline ipc-bench --loongarch64
python3 -B tests/bench/native.py run target/reports/ipc-new --cpu "$CPU" --boots 4 --loongarch64
python3 -B tests/bench/native.py replay target/reports/ipc-new --sha256 "$REPORT_SHA256"
```

## 复验启动盘

```sh
bash tests/alpine/verify.sh --offline --amd64 --loongarch64
```

`--offline` 约束宿主依赖解析。验收仍需要来宾访问软件源。完整步骤见[联网与离线复核](three-isa.md#复现和独立复核)和[四架构计时](../../tests/bench/rounds.md#四架构共盘)。本次 [CI 打包工具](../../tools/ci/README.md)生成的 `glenda.img.zst` 摘要为 `80a9ce75c7601d1463b8de5ea2413d645e6269bc1c6f1123fd2b335680ffd6f5`。解压后核对镜像摘要 `9f01dbb950e176fd89ac35106c943f388e23bf4b40fa0cc028d80dfc35337c07`，四架构均经 SSH 核验架构、发行版和 apk-tools 3.0.12-r0。根卷和登录材料独立于发布镜像。

## 试用包与联网应用

[试用包记录](acceptance/d3baa1c0bb70/trial.json)使用同一张启动盘。逐架构在真实宿主伪终端执行默认串口登录、诊断 shell 和 SSH。普通启动由 BusyBox init 进入 OpenRC。命令模式传输 65,537 字节二进制数据并检查退出码 37，交互终端检查退出码 23，主动断开检查退出码 129。包内只读初始卷保持原样。

[应用结果](acceptance/d3baa1c0bb70/apps.json)来自同一启动镜像，使用后来增加 LoongArch64 支持的[测试程序](https://github.com/Glenda-dev/Glenda/commit/6ded961e5ba633eb068672575923c243eaba5be5)。四台来宾通过 TUNA 镜像获取并校验 apk 包，在同盘重启前后运行 jq、bzip2、SQLite、curl、Git、wget 与 Lua。独立回放与首次生成的摘要一致。此前较早版本的 [SSH 入口检查](acceptance/891acd1e9e58/ssh-cli.json)另行覆盖多种容量的工作卷。

## LoongArch64 大内存启动

固件交接时仍提供 16 MiB CorePool。14 GiB 和 16 GiB 内存若逐页直接映射，单是末级页表就需要约 28 MiB 和 32 MiB。内核在切换地址空间前把 TLBRENTRY 指向自身常驻代码的物理地址，最后一级目录对齐且长度足够的普通 PLV0 可写区间使用 2 MiB 叶。每个叶对应两个 1 MiB 翻译。可执行区、设备、用户页和需要逐帧调整权限的用户池别名保留 4 KiB 粒度。

根据 [QEMU 的 LoongArch 页表遍历实现](https://github.com/qemu/qemu/blob/master/target/loongarch/tcg/tlb_helper.c)，LDDIR 对读取的目录值应用物理地址掩码。内核在直接寻址的重填入口读取完整的末级目录项，以保留 NX 高位，再由 LDPTE 生成奇偶对。空项和保留项会生成无效的 4 KiB 对，避免沿用先前大页的大小。

[QEMU 大内存测试](../../tests/boot/loongarch64_paging.py)复制根卷，用本机临时 QMP 套接字暂停虚拟 CPU 读取重填寄存器，要求观察到两种页大小及 PLV0、NX、可写、缓存一致且地址连续的大页对。它检查直接映射的覆盖量，进入 shell 后正常关机并在停机副本上执行 e2fsck。以下两档均用 QEMU TCG 和同一份 256 MiB Alpine 卷实测，直接映射分别为 14,916,730,880 和 17,064,206,336 字节，具体长度随固件内存布局变化。

```sh
python3 -B tests/boot/loongarch64_paging.py --memory-mib 14336
python3 -B tests/boot/loongarch64_paging.py --memory-mib 16384
```
