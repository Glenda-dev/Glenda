# KHI 控制环的双生产者验证

`runtime/khi` 的 C 队列客户端在同一已打开的上下文中保留 32 对描述符。prepare 分配私有票号并填写描述符，保留的槽没有发布序号。commit 才分配下一个控制序号，最后 release 写 avail.idx。discard 放弃未发布槽。重复提交、过期票号和未提交的完成均被拒绝。跨调用不持锁。与其他操作争用时返回 -7，调用方可以让出后重试。已发布槽只由匹配的 used 和响应序号释放。

* 宿主验证 `bash tests/virtualization/khi/packets.sh` 在 ASan/UBSan 下运行两个 pthread，每轮保留并发布全部 32 个槽，共 64 轮。还验证未发布的伪完成、满环和遗留票号。
* Go 监控器按提交顺序验证描述符，允许独立的两项 DeviceNext 查询反序发布完成。查询和定时器混合时保持顺序。测试使用两种 RAM 提供者，覆盖重复通知和 16 位索引回绕。
* 单核 Mach 载荷的 B 在真实线程续执行期间保留查询，发布前经历 Timer、事件确认和 DualQ 的 AST_PREEMPT。A 获准恢复后先提交查询，B 再提交原票。使用一次通知收割 B、A 两条完成，再次通知无重复结果。此处没有第二个逻辑 CPU。两任务的 KHI 结果由常驻适配器收割，退出后不访问任务栈。
* [四片固定步进记录](producers-report.json)的每次启动都由检查器核对 `KHI producers staged=B release=AB used=BA notify=1 duplicate=empty`。该试验仅验证功能。XNU 的实际范围见[机器层说明](../../../runtime/xnu/README.md)。

按[乱序请求复验步骤](../tool/disorder.md)构建，两个构建命令均另加环境变量 `KHI_PRODUCERS=1`。检查器按镜像元数据自动要求对应证据。另跑 `GLENDA_KHP="$out/mach" go test -race ./services/virtualization/chimera/...`。
