# Alpine 常驻服务与 Linux 多核应用

四个 UEFI 预设默认启动四个逻辑 CPU。自举完成后，所有在线 CPU 从同一入口领取执行许可、处理系统调用和回执，均可响应定时器抢占和定向 IPI。受信 LLGo 服务图仍有单写者区段。调度实现和边界见[对称执行](../../tests/smp/symmetric.md)。

## 真实应用与卷

下表的每份记录单独列出介质摘要。每项使用独立可写副本，QEMU TCG，2048 MiB 内存。四架构指 AMD64、ARM64、RV64 和 LoongArch64。

| 测试 | 完成范围 | 可复核记录 |
| --- | --- | --- |
| Alpine OpenRC | 四架构各四核，两次启动、12 个服务、crond 停止启动与重启、缺失 init 负例 | [启动、SSH、亲和性及 binutils](smp-applications.json) |
| Alpine SSH | 四架构各四核，命令状态 0 和 37、交互终端退出 23、日志命令退出 12，离线检查卷并清理临时授权和密钥 | [SSH 记录](smp-applications.json) |
| RV64 处理器身份复测 | 四核，两次启动的固件 hart 分别为 2 和 0，均进入 OpenRC，验证本地 SBI 信息采样后的路径 | [复测](smp-rv64.json) |
| Debian glibc | 四架构各四核，AMD64 另测 1、2、8 核。核对在线集合、父子进程和 pthread 的亲和性、回环与路由 | [可重放探针](../../tests/debian/cpu_affinity.py) |
| Debian binutils | AMD64 两阶段，版本 2.44-3 | [运行器](../../tests/debian/binutils.py) |
| Debian TCP、文件与 SQLite | 四架构各四核，AMD64 另测 1、2、8 核。每批含四对 TCP 线程、定时等待、fsync、原子替换、读回、四个独立 SQLite 进程与 FULL 事务完整性校验 | [数据](smp-batch.json)与[复验方法](../../tests/debian/batch.md) |

最后一组使用支持异步回执和本地凭据查询的镜像，预热一次，再执行三批固定工作量。AMD64 在 1、2、4、8 核分别完成 0.437、0.566、0.500、0.342 批每秒。四核 ARM64、RV64、LoongArch64 分别为 0.501、0.474、0.692。八核的进程启动与 SQLite 阶段比两核更慢。这些短测与宿主上的其他 QEMU 实例并行，适合定位后续试验，无法据此推断物理机扩展率。原始串口记录和临时卷留在本机或由运行器销毁。仓库只保存可公开的统计和摘要。

## 历史启动握手基线

以下说明和命令对应早期三架构镜像，保留用于核对旧报告。

该检查复用 [AMD64、ARM64 和 RV64 的启动握手](call.md)。常驻系统完成使命后会直接关机，因此需要在常驻入口单独执行启动握手。首核在验证模块批准信息后启动其他处理器，之后才结束初始预算并加载服务。

每个次核根据硬件 ID 和最终页表确认身份，参与即时及延迟回复各一次。最后一轮完成、释放所有握手锁后，次核用 release 发布静止状态，接下来只执行平台停驻逻辑。首核通过 acquire 等待每个次核的确认，超时则停止启动。`GLENDA:QUIESCENT peers=N` 证明 N 个次核已退出握手，没有授予它们后续任务。该记录不能直接证明硬件进入何种节能状态。

该基线中的常驻服务和 Linux 用户线程只由 BSP 调度。固件 CPU 数量和 Linux 的可调度 CPU 数量有不同含义。该检查不测并行应用吞吐、次核重新唤醒、任务迁移、跨核 TLB 失效或多核服务调度。

### 历史复验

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
