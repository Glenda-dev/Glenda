# C3 独立 Native 客户端

`--native-exports` 与 `--tool --channels` 一起选择签名文件 `etc/glenda/chimera.channels` 的 `clients-v1` 工作负载。省略 `--native-exports` 时沿用 `probe-v1`，省略 `--channels` 时不安装导出设备。常规启动无此授权。只给准备、审计和终端角色各自原有权限，另外三次启动独立的 0520 进程。每次重新装载同一个无标准库的 AArch64 ELF，生成新主体、私有根、GNA1、栈、堆和 IPC 窗口，退出并做完 TLBI 才能重用物理地址。

| Native 初始角色 | 真实传输 | 负例和回收 |
|---|---|---|
| Access.tunnel | 透明槽 4 对带 NUL、0xff 和 KHR1 字样的字节原样回显 | 拒绝控制台和槽 5，半关闭后禁止写入，可读剩余数据，关闭流和入口 |
| FileSystem.lookup | 槽 5 打开 /motd、读取 19 字节并关闭 File | 相同操作与路径只授一次，改路径不能复用收据，拒绝未授权方法和过期引用 |
| Agent.execute | 槽 6 调用批准的 program 1，返回退出码、标志和 20 字节输出 | 拒绝未批准的程序，关闭入口 |

## 挂起和恢复

授权来自运行中的 Go 管理器。资源侧按主体和作用域用 0403 投递受限 SEND。独立文件代理持有私有接收端点。托管代理核对逻辑句柄、协议、操作、主体和堆范围，暂存有效输入，移除业务里的堆选择项。客体只收到 KHR1 普通值和缓冲正文。File 授权由客体回显操作标识，返回新会话号，完成本地投递、确认和复核后再发布逻辑句柄。

B2 与下游 IPC 分别通过 0510 接受、0601 取走。两层尚未回复时保留原 Reply ID、请求、SEND 租约、序号和通知进度。管理器、Go 监控器和调用者均不跨客体运行持锁。由设备回调复制数据并归还监控许可后，重新核验来源分支、目标身份、接收代次和回复序号，再经 0602 发布和 0511 确认。弃用操作只收回租约。异常停机保留隔离责任直至本代断开。该路径目前串行处理每个覆盖槽，未验证乱序多请求及错误后的在线重连。当前导出形态为固定文件、单次流回显和内建程序。KHI 客体适配和 XNU 的限制见 [移植记录](../../../runtime/xnu/README.md)。

## 重跑

按 [通道测试](../khi/channels.md) 准备 X、MIG 和 GLENDA。只在隔离 QEMU 使用。

```sh
cargo test --offline -p glenda-core
cargo test --offline --release -p glenda-core local_flight_cost -- --ignored --nocapture
bash tests/virtualization/khi/packets.sh
python3 -B -m unittest discover -s tests/virtualization/khi
out=$(mktemp -d)
KHI_CHANNELS=1 KHI_WRAP=1 bash tools/xnu/build.sh "$out/mach" "$X" "$MIG"
python3 -B tests/virtualization/khi/check.py "$out/mach" --glenda "$GLENDA" \
  --resource-probe --access-probe --tool --channels --native-exports \
  --links --move-probe --release --offline --report "$out/report" --placement both --timeout 260
```

## 测量边界

在 x86_64 Xeon E5-2696 v3 的 release 主机测试中，每个 Parked 为 336 B，每个下游 Flight 含源租约为 384 B。单个 Native 为 8248 B，单个 Proxy 为 11208 B，已计入各自内嵌状态。微基准用同一 28 B 输入、相同本地接收端和方法，预热一批后交替测 101 批，每批 1000 次。同步调用的每批平均耗时中位数为 506 ns/op，批均值 p99 为 521 ns/op。挂起再恢复路径分别为 889 和 913 ns/op。不含用户切换、设备、Go、KHI 和调度，不能推导单次调用 p99 或实机性能。

## 调度和代码发布的对照

[诊断记录](export-diagnostics.json) 保留了普通 TCG 的早期失败。前三次带交接的组合在硬件路径启动保底服务时越过期限。该路径的实际配置不受交接开关影响。第四次关闭托管交接，四项完成了三项，用户部署的托管路径在 execution 调用中触发定时器。固定宿主 CPU 亲和性未消除超时。各次都保留原预算并停止。

私有诊断构建仅采样 17 次保底服务的开始、激活、截止和离开时刻，等这一组调用都结束或中断后再打印记录。随后在同一硬件虚拟化路径、用户部署的四片引导镜像上重复冷启动。每一组使用相同镜像和新 UEFI 变量。两组均为普通 TCG，4 个宿主 vCPU，未加 icount。保底角色每次都获得完整 250000 tick，之前组 102 次调用最慢一次为 57713 tick。六次启动两次完成，四次在文件工具首次提交前被 10 毫秒的 EL0 定时器截停。此时的程序计数器均落在 memcpy 内或返回点。后一组六次均完成，102 次保底调用峰值 53278 tick。

后一组在同一签名 ELF 的六次串行启动之间保留代码，免去重写同一段指令。唯一 LOAD 段只含静态只读的 .text 和 .rodata。用户不能写入。旧根完全失效并收回窗口后，清空其余物理页，管理者再逐字节检查加载内容和补齐的零字节。每次发布前撤下直接映射并重新建立私有根。最后一次退出后连同代码一起清零。不同身份没有共享可写页、堆或可继续使用的授权。正式版将完整核验放在最后的发布步骤。

诊断程序按约 1 毫秒采样 QEMU CPU 0 线程的 schedstat 和主缺页计数，并记录 Linux 全局 memory PSI full 时间增量。采样未发现能够直接解释失败的长时间就绪排队。宿主内存压力和其他工作负载在各轮间有变化，观测结果不足以认定所有超时均来自代码重译，也不能证明已解决保底时限的可复现性。诊断镜像未用于正式验收。

## 正式组合

[四片正式报告](export-report.json) 记录无诊断插桩的 release 组合。在较低宿主负载下，普通 TCG 一轮完整通过。每个镜像含四个 ISA 切片，实际启动的是 AArch64，4 个宿主 vCPU、1 个 KHI 逻辑 CPU。XNU 载荷是指定版本的 Mach 调度移植，范围见前述移植记录。

| 管理者 | 后端 | 监控调用 | 额外交接检查 |
|---|---|---:|---|
| kernel | 硬件虚拟化 | 4576 | 位 12、Go 交接 |
| kernel | 托管 | 2651 | 0523、0524 与 AP1 |
| user | 硬件虚拟化 | 4575 | 位 12、Go 交接 |
| user | 托管 | 2691 | 0523、0524 与 AP1 |

每次都核对 6 个相异主体的同一签名镜像摘要及退出回收。新增客户端共 20 次 B2 调用，其中 6 次等待客体实际回应，传输 5 对 KHR1 帧及 1 次透明流回显。仅验证列明的固定授权和工作负载。
