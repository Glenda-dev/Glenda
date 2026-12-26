# VM1 的 AArch64 实现与验收

本文记录 [硬件虚拟化规范](../design/HYPERVISOR_V1.md) 和 [核心修订 10](../design/RUST_VERIFIED_CORE_V1.md) 在本机启动产品中的可执行范围。验收环境为 QEMU TCG、AArch64 virt、neoverse-n1、GICv3 和 VHE。仿真结果用于功能核对。时钟、吞吐量、真实设备隔离和宿主跨核迁移都需要单独的物理平台验证。

## 复现

在仓库根目录运行。需要 Glenda 的 AArch64 UEFI 构建环境、LLGo、Linux 主机、Python 3.11 以上版本、LLVM、cpio、QEMU 和 arm64 Linux 内核构建依赖。开发切片由本次构建的批准记录绑定。测试用的临时根包含串行测试传输声明。选择独立的报告目录，脚本会创建或截断其中的测试卷。

```sh
out=target/vm1-test
bash tests/virtualization/vm1/linux.sh "$out"
python3 tests/virtualization/vm1/check.py "$out/linux/arch/arm64/boot/Image" \
    --report "$out/uefi" --dev-slice --reset --rounds 2
```

[linux.sh](../../tests/virtualization/vm1/linux.sh) 校验 Linux 6.18 原始 tar 包，使用 [参考配置](../../tests/virtualization/vm1/linux-6.18.config) 和独立输出目录构建未修改的 arm64 Image。若已有 tar 包，将其路径作为第二个参数。检查器也可接受调用方提供的 Image，报告中的 reference_config 仅为参考配置摘要。各工具链实际生成的 Image 以报告摘要为准。

[check.py](../../tests/virtualization/vm1/check.py) 每轮从 UEFI 重新启动 Glenda。将轮数设为 100 可复跑长测。加 --reset 时，每轮首次 hvc0 交互发出 reset，在同一宿主中再引导一次 Linux，第二次才发出回显内容并关机。无 --reset 时每轮仅引导一次。每个 Linux 实例均须满足下列条件。

- 启动双核并到达 /init，任务亲和性从 0 切到 1 再回到 0。通过 sysfs 关闭 CPU1，核对离线状态和调度拒绝，再重新上线并实际迁移到 CPU1。
- 在首个设备 MMIO 退出尚未完成时，由测试传输请求暂停。实际计数器至少经过 100 毫秒，虚拟时钟继续前进，两个运行者的扣账值均保持不变。恢复后由原运行者完成该退出。普通 VM1 启动不主动插入该暂停。
- 通过 VirtIO-blk 在 16 MiB 的独立测试卷中写入固定扇区并刷新，重启后逐字节核对内容。通过 VirtIO-net 与独立对端交换以太网帧，验证地址、协议号和数据。通过 hvc0 收发整行。外部测试进程仅通过串行传输与 LLGo 设备模型交换载荷。
- SYSTEM_RESET 先封门、退役旧根并完成二阶段失效，再重新开放暂存映射、清零 RAM、从原始镜像装载并建立新根。保留卷，同次宿主启动内最多允许四次系统复位。SYSTEM_OFF 不交给宿主固件执行。

### 四片映像与双部署

长测使用同一份 Linux Image。每个部署单独构建包含四个 ISA 的 ESP，在 AArch64 仿真机上实际运行。每轮启动一个新的 QEMU 进程并使用全新的 UEFI 变量存储，沿用该部署上一轮的测试卷。长测不加 `--dev-slice`。若尚未准备离线缓存，去掉 `--offline`。如使用预编译 CLI，给 check.py 增加 `--glenda "$glenda"`。

```sh
for placement in kernel user; do
    python3 -B tests/virtualization/vm1/check.py "$out/linux/arch/arm64/boot/Image" \
        --placement "$placement" --report "$out/$placement" \
        --offline --build-once --rounds 100 --reset
done
python3 -B tests/virtualization/vm1/series.py "$out/kernel" "$out/user" >"$out/comparison.json"
```

[series.py](../../tests/virtualization/vm1/series.py) 默认逐份检查两个目录各 100 轮的原始串口摘要和事件顺序，复核 vm1.json 中的管理授权、两次运行回执与最后卷内容，要求两种部署使用不同管理模块且客体输入、CPU 和 DTB 配置一致。只做后续模块或设备变更的冒烟复验时，使用两个新目录，三次命令均传 `--rounds 2`。不同构建的证据不得拼成连续长测。

两种部署均须经过 UEFI 和内核对 GMI1 的双重批准，两个保底服务上线，经 0510 打开分区视图。kernel 的管理程序在 EL2 执行，经 040A 注册，获 4 项授权。user 的管理程序在 EL0 执行，经 0520 注册，获 5 项授权。两者均无 admin。Linux 复位时重新发出客体启动事件，保留同一个管理程序。最后关闭视图，检查管理模块完整生命周期、退役以及映射清零。

### 如何核对报告

每轮成功后更新 vm1.json，原始串口输出为 boot-N.log。需核对实际完成的 boots 数和每项 runs 数。复位场景每个 boots 下应包含两个 runs，两个根标识递增且 DTB 摘要相同。根编号作用域限于本次宿主引导。

| 字段 | 来源及含义 |
| --- | --- |
| image、initramfs、reference_config、volume | 客体 Image、启动归档、参考配置及最近一次已刷新测试卷的 SHA-256 |
| qemu、cpu、accelerator、host | 模拟器版本和运行配置，以及当轮 EFI 入口、内核容器、Chimera 模块容器和启动索引摘要 |
| tx、rx、flush、read、written | 外部对端确认的帧数、刷新次数、读写字节数，按宿主引导汇总 |
| boot_cpus、host_mask、vcpus、features | 引导 CPU 目录项数、获准执行客体的宿主核集合、逻辑 vCPU 数和有效特性掩码。基准配置 4 个引导 CPU，mask=1，仅 CPU0 承载两个 vCPU |
| dtb_bytes、dtb、leaves | 撤去宿主暂存映射前对实际传给 Linux 的 DTB 取长度和 SHA-256。512 MiB Linux RAM 初始有 255 个 2 MiB 叶与 511 个 4 KiB 叶，合计 766；另留一个 4 KiB 页待建 |
| demand_creates、demand_joins | GPA 0x46001000 的建页与合并请求计数。未触达时允许创建数为零 |
| pins_queues、pins_posted、pins_completed、pins_live | 五个设备队列提交、完成与退役后在途引用。已提交但未完成的描述符可在设备重置时撤销，退役后引用必须为零 |
| handoffs、resumes、suspended_scan | Go 运行时进入与返回硬件运行边界的次数，以及暂停期间检查记录 |
| hz、pause_ticks、pause_charged | 硬件计数频率、暂停期间的虚拟 tick 增量、暂停新增扣账。只有实际核对扣账不变后才记录零 |
| entries、budget_irq、ticks0、ticks1 | 进入后返回的硬件切片数、宿主预算定时器中断数和两个运行者分别结算的计数器 tick |
| wfi、wake、sgi、on、off | WFI 退出、登记等待后恢复的次数、ICC_SGI1R 陷入、成功 CPU_ON 和 CPU_OFF 次数。已存在待办的 WFI 无须登记等待 |
| root、log_sha256 | 退役的域 3 根标识，以及原始启动日志的 SHA-256 |

[独立 HAL 夹具](../../tests/virtualization/hal/README.md) 支持同一个 EL2 实例连续重建 100 次根，另有无 VHE、KHI 只读页写入、GIC 活动源路由、锁存及列表寄存器检查。夹具借助宿主内存后备和外部 Go 进程，绕过 UEFI、签名装载和 LLGo 临时复制窗口。应分别记录两类测试的轮次和结果。

## 权限与寿命

1. [加载器](../../boot/loader/src/firmware.rs) 对硬件产品保留 EL2，要求位 3 和 11。内核实测 EL2、VHE、GIC 和二阶段能力后取交集。[引导目录](../../kernel/core/src/invoke.rs) 只在有效配置上给出 kind 7 DOMAIN，0409 校验对应来源后返回 32 位 IPA 的三级几何。位 12 不可用。
2. [核心域所有者](../../kernel/core/src/hypervisor/domain.rs) 同时保活 CPU0 调度权、普通 RAM 和硬件权。核验物理范围，不允许表页覆盖客体 RAM。预留的 256 KiB 包括硬件表和所有者记录。专用启动空间以 0101/0102、F=1 形状建立域 3 根，以 F=0 建立 VCPU。管理权、运行者和复制入口分开。每次 0905 消费绑定运行者的一份许可。暂停、退役和复位经过票据确认。
3. [机器层](../../kernel/arch/src/aarch64/hypervisor.rs) 在真实 EL2 建立二阶段表，按最终叶检查范围和权限。硬件执行入口保存并恢复 EL1 系统寄存器、计时、GIC、浮点和 SIMD 现场。两个运行者在单个宿主核串行执行。切片之外才调用设备模型。
4. [受限复制](../../kernel/arch/src/startup/virtual_machine/guest_ram.rs) 在装载后撤除硬件客体整片 RAM 的宿主直映。Go 侧每次提交不跨 4 KiB、长度至多 992 字节的 GPA 请求。Rust 核对实际二阶段叶，按 0323/0324 检查读写权限，仅为一次复制建立无执行权的临时页面，完成后立即断开并失效。自然对齐的 1、2、4、8 字节访问使用 acquire/release。KHI 已用环和事件页只允许生产者在其专用页上发布，客体保持只读。
5. xnu-vm 经硬件入口运行 KHI。xnu-hosted 使用 [受信承载者](../../kernel/core/src/carrier/hosted.rs) 及位 10，在独立的受信 CSpace 中登记只读段、代码、数据、栈与窗口。入口仅提供受限查询，不能凭首主体 admin 执行请求。退出后先撤映射，再解除分支保活。[KHI 检查器](../../tests/virtualization/khi/check.py) 区分互操作夹具与 XNU Mach 调度器移植版。两者均不构成完整 XNU 系统启动证据。

## 验收边界

- 本路径使用预分配 RAM，允许一个保留页按需安装二阶段叶。跨页分片、旧 mapID、门控、唤醒与撤权有核心回归。Linux 正常启动长测不覆盖规范 §5.2 的第二叶并发缺页归并、首段写入后强制替换、延迟回执与真实设备撤销的组合场景。
- 已有专用引导所有者、串行设备和实际预算中断。仍需验证独立服务跨宿主核运行、独立控制进程退出后的恢复、全部旧门铃与设备写回竞态。通用对象管理和调度服务不由本测试覆盖。
- 设备为 VirtIO-MMIO 虚拟设备，卷和以太网对端由测试进程提供。没有直通、DMA 隔离或位 12 加速对照。仿真记录不能作为物理时延或性能基线。
