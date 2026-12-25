# 环境视图服务

`services/fs/views/guest` 是独立的 LLGo 常驻服务（句柄 24）。当前一个 Linux 环境使用一个实例。主机名、域名和 hotplug 配置只存于该实例。读操作按次生成快照，不持有用户指针，也不缓存上次成功结果。相隔两次 read 的计数值可能变化。

## 权限与数据流

只有 unix-files（9）可以调用 views。unix-files 负责路径遍历、挂载变更、权限检查、描述符和偏移。它根据发起任务解析 `/proc/self`，按真实描述符表和终端状态枚举 fd、pts，路由 `/dev` 设备操作。临时存储仍使用 unix-files 的 16 MiB 授权区，仅可挂载于 `/run`、`/dev/shm` 和显式挂载的 `/tmp`。views 无权读取该内存。两服务通过同一份 `protocol.go` 共享只读节点编号与挂载名称。unix-files 中的相对符号链接让单包 LLGo 构建直接使用该源文件。

| 操作 | 参数与结果 |
| --- | --- |
| 1 读取 | 节点、偏移、读取上限、输入长度。成功返回字节数，越过末尾返回 0。 |
| 2 写控制文件 | 节点、字节数。主机名、域名和 hotplug 仅允许有效 UID 为 0 的调用者写入。 |
| 3 读写名称 | 名称编号、写标志、长度。uname、设置名称和 proc 控制文件共用同一状态。 |
| 4 挂载快照 | 参数同读取。控制页第 17 号字以每项 5 位编码八个挂载的生效位和四个标志位。另传根目录绑定挂载的目标路径。 |

借用区最小 8192 字节。命令行和环境来自 unix-files 在 exec 时保存的各至多 4096 字节。程序短名或绑定路径放在偏移 4096 处。打开进程报告时在打开文件描述中保存 PID，读取时通过第 18 号字传入。views 每次调用 unix-process（8）的操作 18 查询槽位、进程状态、身份和启动时刻。槽位已释放或改属其他 PID 时返回 ENOENT。嵌套调用会覆盖第 7 至 18 号字，服务预先取出所需元数据。

核心操作 7 提供时间，操作 20 提供受管内存总量、空闲字节、处理器数量和根卷容量。cpuinfo 还使用调度器提供的 ELF 架构编号。系统没有 Linux 启动参数时 cmdline 仅返回换行。版本、设备编号、挂载类型和逻辑回环接口参数属于 Linux 兼容 ABI。当前没有独立 CPU 空闲时间及完整的 Linux 进程统计，uptime 的第二列和 stat 中未采集的计数保留零值。hotplug 写入仅更新配置。

## Alpine 挂载来源

每次引导时，`services/unix/unix-files/guest/mounts.go` 的 `unmounted` 和 `mountFlags` 从零开始。`mounted` 预设启用 /proc、/sys、/dev、/dev/pts。/run 也由服务预设，前提是 `ram()` 可取得有效授权区。五项都无需 init 首次建立。对已生效的同类型挂载再次普通挂载会返回 EBUSY，带 MS_REMOUNT 可以更新标志。卸载后再挂载也可改变标志。

A1 在 PID 1 的 /bin/sh 中读取 /proc/mounts，B1 在另一次引导的 OpenRC 启动和登录后独立读取。两阶段的 `mount_evidence.rows` 保留完整表行及顺序，`views` 按路径记录来自上述实现的 `initial_source` 和实测 `options`。B1 的 `options_differ_from_A` 只比较两次快照。例如 /dev 从 rw 变为 rw,nosuid,noexec 表明两次观察的选项不同。无法据此确认 init 执行过哪次挂载、是否有失败的重复请求，或两次读取前是否发生过卸载和重建。复核时从各自串口按命令及退出标记重新提取表格，拒绝重复目标，逐项检查根卷和五个视图的类型，并核对报告。

## 网络快照

views 经 unix-socket（13）操作 14 读取网络栈。链路状态使用键 0。其余网络报告使用键 14，一次调用生成 144 字节的小端快照，避免原先一次读取分别查询 13 次、在各次查询间推进网络栈。前 13 个 64 位字依次对应标量键 1 至 13，后五个字依次是外部接收字节、驱动确认发送字节、本地投递字节、发送丢弃及本地投递丢弃计数。发送队列重试不会重复计数。本地成功投递的帧同时计入 lo 的收发。短记录返回 EIO，底层错误原样传递。ARP 只展示协议栈最近观察到的有效邻居。

## 验证

- `go test -count=1 ./services/fs/views/guest ./tests/guestfiles` 覆盖双架构 CPU、进程槽复用、权限、偏移、网络调用次数与短记录、挂载更新及真实文件操作。
- `python3 tests/guestnetwork/test_stack.py` 在宿主运行实际网络栈，验证回环统计，并将 QEMU 用户网络传输的帧长合计与快照逐向比较。
- 使用 `tools/llgo/build.sh` 分别构建 views 和 unix-files，使用 `services/network/network/build.sh` 构建网络服务。三者需使用同一版节点与快照协议。每个目标均验证 AArch64 与 RV64 的 ELF。
