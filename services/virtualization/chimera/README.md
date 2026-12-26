# Chimera 管理服务的双态装载

`manager/` 提供共用的 Go 管理逻辑。`tools/llgo/chimera/` 分别输出 kernel ET_REL 和 user ET_DYN。两种模式都从同一份服务清单、IDL 和 LLGo 源码生成，分别校验 GMA1、Glenda NOTE、GMM1、语言块和运行时表。内核把五项生命周期操作送给核准的钩子，用户模块使用私有地址空间、受限 GNA 和控制端点，按 0510、0601、0602 及完成队列语义返回。用户管理器不能触及物理地址、设备门或外来内核的执行上下文。

`guest/` 是独立的受信设备桥。管理模块仅接收计划参数、内容摘要、状态和授权信息。KHI 托管机器适配器与用户管理模块各自登记，分别使用自己的承载线程、栈和 TLS。

## 复验

先按 [XNU 单核移植说明](../../../runtime/xnu/README.md) 构建 Mach 载荷和 MIG。仓库根执行下列命令。CLI 需要离线编译工具、LLGo 和 QEMU UEFI 环境。

```sh
cargo build --offline -p glenda-build
cargo test --offline -p glenda-build -p glenda-module
GLENDA_KHP="$PWD/target/khi-mach" go test -race -count=1 ./services/virtualization/chimera/...
python3 -B -m unittest discover -s tests/virtualization/khi
python3 -B tests/virtualization/khi/check.py target/khi-mach \
  --glenda target/cargo/debug/glenda --offline --release --placement both \
  --resource-probe --access-probe --move-probe \
  --report target/khi-management-report --timeout 260
```

正式构建把两份 `module.fatelf` 连同 `module.abi`、IDL 快照、`package.toml`、逐 ISA 符号和 `checks.json` 写到 `target/dist/chimera/1.0.0/{kernel,user}`。单片开发构建不替换四片包。检查器在 `khi.json` 中分别记录包摘要、实际执行级、登记接口、授予项数、载荷身份和串口日志摘要。同一模式的两个后端应使用同一份管理包。

## 正式产品

签名 GMI1 的模块 2 和 3 是 execution 和 memory。二者分别启动并执行实际调度和页分配。模块 4 是 partition，模块 5 是 Chimera。GMI1 有两条启动绑定。Chimera 的 view 输入连接 partition 的第 1 号出口，按 `glenda.chimera.View.reader` 限定。workers 输入连接 execution 的第 1 号出口，限于 `glenda.execution.hosted.Workers` 的 14 项操作。独立批准记录覆盖整个索引与根摘要。加载器和首主体各自复核这份批准，根中仅携带镜像、部署输入、IDL 快照和受信设备桥。单片开发例外由签名索引显式选择。监督者保留常驻服务至系统关停，管理模块和视图在客体离开后分别退役。

虚拟化产品的启动预约为每 10 ms 首主体 1 ms、execution 和 memory 各 4 ms。启动期间每个角色使用自己的 reservation、固定栈和 TLS，超时会使整机验收失败。进入独立 VM 运行阶段后结束首主体的启动日历，未验证长期多服务共调度。独立救援产品仍使用各 3 ms。独立回归曾在主机负载下观察到一次真实预约超时，系统按约定停止，同一配置重跑通过。

## 2026-12-26 签名四实例产品实测

AArch64 QEMU TCG 使用四片包启动 Apple xnu-12377.121.6 的 Mach 单核移植。四片指交付包包含四个 ISA，实际启动目标仅为 AArch64。每次都收到两次拒绝、运行态观测、五项生命周期操作、资源撤回和映射归零证据。下表中的设备桥调用数仅为当次观测。

| 模式 | KHI 后端 | 管理器执行级 | 登记 | 授予项 | 设备桥调用 |
|---|---|---|---|---|---|
| kernel | 硬件 | EL2 | 040A | 5 | 159 |
| kernel | 托管 | EL1 | 040A | 5 | 336 |
| user | 硬件 | EL0 | 0520 | 6 | 161 |
| user | 托管 | EL0 | 0520 | 6 | 352 |

这轮使用 release 和普通 TCG 多线程模式，打开三个探针。每次都核验 GMI1 四模块四实例两条绑定、常驻服务、0510 传输、三个资源、错误版本拒绝及会话关闭。曾在宿主竞争时触发保底服务时限，系统按约定停止。表中仅记录另一次完整通过的运行。复验固定步进时请用 `--icount` 替换 `--move-probe`，结果仅衡量确定性功能，不能证明多核并行或时延。

### 执行交接与挂起期间的回收

托管模式经签名的 execution 服务处理 22 次 0510 请求。打开 `--move-probe` 后，受控用户程序 A 的首次 SVC 暂停在 CPU 0，另一地址空间的 B 获得调度。验证错误主体不能接收 A 的故障，Kick 后先处理 AGAIN 再提交，停用旧承载并经 0524 转移至 CPU 1。A 在 CPU 1 实际进入第二次 SVC 并退出。这里的 A、B 是外部用户程序，独立于 XNU 内部的两个 Mach 任务。硬件模式未调用这组调度操作，仍要求通道退役。

硬件运行第一次 0905 交接时，Glenda 的 Go 运行时在挂起状态停下变更堆的执行者，扫描一个根及其关联对象，释放一个旧对象。完成信号在收拢期间到达，恢复必须等收拢结束。恢复时 Go 检查收据，退役后释放最后两个对象，旧回调被拒绝。日志含 `GLENDA:VM1 STW`。此路径使用仓库的 `runtime/go`。标准 Go 的 `runtime.GC()` 只在宿主侧测试执行，无法据此证明托管 XNU 与完整标准 Go 收集器同时运行的行为。物理热拔除仍需独立验证。

## 资源和授权的复验

`tests/virtualization/khi/check.py` 的 `--resource-probe` 和 `--access-probe` 可独立开启。二者由签名启动内容选择，常规启动没有这些试验分支。复用已有 KHP 目录可运行

```sh
python3 -B tests/virtualization/khi/check.py "$KHP" --glenda "$GLENDA" --offline --release --placement both --resource-probe --access-probe --report "$OUT"
GLENDA_KHP="$KHP" go test -race ./services/virtualization/chimera/...
```

资源试验用同一实际 View 和两个独立实例标识，验证排他卷、重复请求、撤销、回收阻塞、迟到完成及新版本重现。没有并发引导两台机器，也没有物理 DMA 或热拔除。授权试验经正式签名管理器验证 5 个独立分支，含审计、终端、隧道、只读查找及代理，检查待交付、交付、旧代、错误协议、主体不符及父授权撤销。常规管理请求另检查观察者无启动权限。探针仅使用监督者私有的工作包，未向普通来宾开放新系统调用。

Go 包 `khi.Proxy` 使用实际 KHR1 共享队列模型。绑定独占端口，固定主体及代次、协议、方法和槽位或程序号，保存交付与关闭义务。测试覆盖只读文件访问、子授权交付失败及撤销、乱序和失联清理、代理参数和通道类型隔离。当前文件与执行代理的远端测试由 Go 队列对端应答，真实客体内的文件服务、进程创建与 Native 客户端交付需独立验证。
