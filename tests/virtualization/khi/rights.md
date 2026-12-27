# XNU 两个私有任务的 IPC 引用

按[共同启动配置](common.md)重新构建 Mach 载荷，执行检查时取 `--placement kernel`。启动前核对上游提交和链接可达清单。机器层从 `ipc_right.c` 保留 IPC 空间加锁、按名称查表、读取引用位、更新与归零后撤销表项的代码，从 `mach_port.c` 保留 `mach_port_type`、`mach_port_get_refs` 和 `mach_port_mod_refs`。只接纳没有关联端口对象和通知的 dead-name 权利。该配置未接入 Mach guard 异常分发，引用下溢返回 KERN_INVALID_VALUE。

两个任务在实际续执行中以自己的 IPC 空间操作名称。A 在磁盘等待前把引用数从 1 加到 2。A 挂起时，B 用 A 的名称在自己的空表中查询，必须得到 KERN_INVALID_NAME。随后 B 取得自己的名称，并跨 DualQ 抢占保留两个引用。两者分别在续执行前后确认类型、发送引用为零，减去 3 失败且原有两个引用不变。各自恢复后一次减去 2，按旧名称再查类型和引用数都必须失败。原有退出检查要求任务表项全空，IPC 空间和端口回到引导基线。

该用例只涉及私有命名空间中的 dead-name。未开放发送或接收权、端口导出、MIG 消息服务、BSD 进程或宿主端口。

[双入口报告](rights-report.json)记录了四架构 release 介质在硬件和托管入口的完整启动。两个串口均在 A 退出后、B 退出报告之前输出 `IPC dead names A B private refs=2 underflow denied stale cleared`。该轮增加链接可达清单的强制检查前，已在对应清单中核对这五个入口。
