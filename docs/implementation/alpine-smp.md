# 多核固件下的 Alpine 常驻服务

该检查复用 [AMD64、ARM64 和 RV64 的启动握手](call.md)。常驻系统完成使命后会直接关机，因此需要在常驻入口单独执行启动握手。首核在验证模块批准信息后启动其他处理器，之后才结束初始预算并加载服务。

每个次核根据硬件 ID 和最终页表确认身份，参与即时及延迟回复各一次。最后一轮完成、释放所有握手锁后，次核用 release 发布静止状态，接下来只执行平台停驻逻辑。首核通过 acquire 等待每个次核的确认，超时则停止启动。`GLENDA:QUIESCENT peers=N` 证明 N 个次核已退出握手，没有授予它们后续任务。该记录不能直接证明硬件进入何种节能状态。

常驻服务和 Linux 用户线程继续只由 BSP 调度。固件 CPU 数量和 Linux 的可调度 CPU 数量有不同含义。该检查不测并行应用吞吐、次核重新唤醒、任务迁移、跨核 TLB 失效或多核服务调度。

## 复验

先按原有 Alpine 流程准备三种架构的离线工具链、固件、探针和基线卷。在仓库根目录运行以下命令。每组使用独立输出目录、单个私有 256 MiB 卷和 2 GiB 来宾内存。普通 Alpine 预设和原单核验收仍使用 1 vCPU。

```bash
set -euo pipefail
export CARGO_NET_OFFLINE=true GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
export GLENDA_LLGO_REV=$(cat target/host/llgo/revision)
cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine
python3 -B tests/alpine/test_smp.py
out=$(mktemp -d "$PWD/target/resident-smp.XXXXXX")
for arch in x86_64 aarch64 riscv64; do
    python3 -B tests/alpine/smp.py "$arch" "$out/$arch-4" --cpus 4
done
python3 -B tests/alpine/smp.py x86_64 "$out/x86_64-8" --cpus 8
```

[独立测试入口](../../tests/alpine/smp.py)核对介质与 ELF、模块及路由。三次引导均须先完成全部次核确认和两轮 Call，之后才出现 24 个常驻模块。AMD64 使用 Q35、OVMF、现代 virtio PCI，并逐一复核 APIC ID、最终 CR3 和 SIPI 页撤销。默认使用 TCG。只有具备可用 `/dev/kvm` 的 AMD64 宿主才可显式指定 `GLENDA_X86_ACCEL=kvm`。

- A 从私有卷启动 `/bin/sh`，核验动态链接、CoW、管道、信号、等待、文件身份及同步。
- B 在同一卷上重启 `/sbin/init`，核对持久化结果、OpenRC 阶段、登录会话和 crond 停止、启动与重启。A、B 结束均检查文件系统、内存回收和正常关机。
- missing 不接根盘，要求通过管理服务拒绝并回收资源，禁止启动 persona。

`smp.json` 记录镜像、CPU 数、每次启动的 BSP 硬件 ID 与串口摘要，并关联原有的 `system.json`。这些独立结果不计入单核完整验收。保留本地证据目录时注意其中的主机路径、串口和交互记录。
