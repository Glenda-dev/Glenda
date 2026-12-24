# Glenda 原生 Unix 服务协议 v1.0 · 修订 3

> **已冻结 · 2026-12-25**　单机、单个配置 ISA，纯 Go 系统服务。允许合格的跨服务嵌套同步调用。方法、编码与 UnixError 不变。本轮实际交付目标只有 Linux Persona。原生 libc、其他 Persona 和 POSIX 全标准认证均在范围外。

## 1 范围和协议身份

**范围怎样算完整。** 以[逐号矩阵](./LINUX_SYSCALL_MATRIX_V1.md)中 Sentry 对应的 Unix 能力为本版全集。385 个源名称中，276 个进入七个通用 Unix 协议，20 个进入 Linux 扩展，89 个按准确拒绝或增强复用规则处理。T 组进一步拆分 ioctl 的终端命令。共 175 个通用方法和 20 个 Linux 扩展入口。此表是设计契约，未来源文件和生成绑定必须与它双向核对，不提供运行中的服务或 libc。

**归属。** 原生库为 `glenda.unix@1.0.0`，P、F、W、N、T、M、C 是表格简写。每一组是独立协议，映射到五个部署包。X 另属 `glenda.linux@1.0.0`，不产生第六个 Unix 包。Linux 号码绝不直接充当公开服务方法号。以 F1 为例，实际 serviceOp=1，由 Files 的绑定会话解释。P27、F13、F45、F46、F48 保留，不可复用。R 行没有虚假成功的空方法。

**两种调用方。** Linux 入口按 Linux 机器约定读取六个参数，解析为下表操作。未来原生调用方直接构造这些操作，复用相同 Unix 身份与状态。新 ABI 只补自己的数据视图转换和特有语义。独立服务之间用[IDL](./IDL_V1.md)与[核心修订 7](./RUST_VERIFIED_CORE_V1.md#L1134)的受权 IPC。每个系统服务包有独立入口、端点与生命周期。同属一个内核不授予随意函数调用权。

## 2 消息、用户数据与失败语义

### 2.1 统一的任务绑定

一次会话事先绑定环境、分区、Unix 任务实例、进程与线程代次、当前地址空间及代次、ABI 数据视图、获准发起者和方法集合。会话由已获权的管理服务建立，服务端根据真实端点实例、保护标签及来源身份核对，不能由用户提供的数字声明。核验先于任何访存和副作用。执行者变化、exec、授权撤销和服务重绑都要复核。

每个协议定义 `all` 为本快照列出的有效方法集。不含 reserved。产品通过 rights 引用，使用 only 收窄。常规进程、调试、系统管理、网络管理、跨进程访存及其他受限操作分别授予会话。即使 all 被授予，凭据、资源范围和对象专有访问检查仍然有效。服务内部的多步协作使用明确授权的任务子会话，不能把自身较宽的权限默认为客户端权限。

### 2.2 形式与字段

- 下表的签名是规范性方法定义，所有偏移与长度按[IDL §3](./IDL_V1.md)紧密小端编码。计数仅含普通请求字段，最大为 56 字节。单一标量结果放 value，空返回也必须完成。所有方法默认禁止自动重放。保留未用位为零，未知选择值须拒绝。
- 一个方法若有多个源入口且注明选择字段，按“来源名或控制入口”从左到右自 0 编号。稳定编号不能插入重排。which、how、scope、form、action 在未标为选择字段时保留本操作本义。例如 C4 的 which 选择计时器，form 选择读或写。P30 的 action 选读写入口，which 保留对象类别。布尔值只允许 0 和 1。
- dir、fd 和 pid 为 i32。默认目录以 AT_FDCWD 的语义传入，省略的 flags、resolve、可空指针及未用字段置零。FD 定位时取稳定打开引用，后续只使用该引用。无符号 ID 中需要“不变”的场合以全一值表示，负 PID、特殊 fd 和合法零值不是通用空值。
- u64 地址字段只表达任务地址空间中的用户 VA。path、name、text 等字符串按操作约定检查终止和上限，标量输出按目标宽度检查。向量先一次性获取控制描述，再检查总长、乘加溢出和每一段。不能把地址转成 Go 指针。参数为地址还是普通数值，必须由具体方法和已验证的选项决定。未经解码的命令不能直接转交给更高权限设备。
- 用户数据记录采用绑定时固定的视图。首个视图为所选 Linux 6.18 LP64 UAPI，结构布局由 Linux 插件的受审转换资料定义，包含各 ISA 的 stat、sigset、timespec、msghdr、iovec、termios、clone_args、ioctl 及其尺寸与回写规则。需要转换的复杂结构可先由前端解码为受控快照，通过有界数据接口传递。不得把 Linux 布局嵌进通用文件对象或等待队列。未来原生 libc 采用自己的视图适配，调用者不能在单次请求中偷偷切换视图。
- `UnixError` 为明确的正整数错误集，与本版参照的 Linux 6.18 asm-generic 公开 errno 号码对应，重名别称使用同一值。只有当前操作允许的错误才可返回。对普通成功，business=0，value 按结果类型扩展。协议错误、核心终局、未知业务结果分别处理，不能把一个统一错误重复套用到所有调用。Linux 前端才将 errno 转成原始负返回值。内部重启标记不得作为公开 errno 暴露。

### 2.3 归一化与传输

- open、creat、openat、openat2 共用 F3。creat 补写入、创建和截断。openat2 的大小和未知尾部在进入 F3 前核验。文件提供者用 IDL grant 交付长期端点，F3 为 Unix 客户分配 FD 并返回 i32。两者的返回层次不同。
- P3 普通 clone 将扩展地址和大小清零，clone3 用 args、size 并将未使用的旧式字段清零，按快照恢复字段。P6 中 selector=−1 表示 wait4，此时 id 是原 pid 选择值，其他 selector 使用 waitid 的 idtype 数值。P17 由 new 和 old 是否存在选择读写。F22 的指定预读入口由绑定明确转换为 WILLNEED 范围。F25 无目录形式使用当前目录，F32 的目录删除补 AT_REMOVEDIR。N8 的 length 在设置方向是数值、读取方向是用户地址。
- 一至三个标量或空参数，且无需普通路径独有的内容时，允许 Endpoint.Call（060F）。按签名次序每个参数占一个业务字，窄值按 IDL 的有符号性扩展，bool 为 0 或 1，未用字为零。需要调用者完整身份的操作不能走只有 tag 的 Short。未受理的回退路径用原协议的紧密编码，不能再套一层 Call。fd、用户地址、长度本身均不产生权限。
- 表内用户地址描述原始调用。后端执行中需要 Loan 时由内存服务发起附带受权区域的普通下游请求，不能把地址或 loan 编号作为整数伪装成原生附件。实际分发与回收见[系统服务 §6](./SYSTEM_SERVICES_V1.md)。

### 2.4 内核态绑定

按[系统服务 §5.1](./SYSTEM_SERVICES_V1.md#L150)和 [IDL §5.1](./IDL_V1.md#L116)在同步链外选路。进入 Direct Call 后只能继续经核验的同步子调用。KHandle 只定位会话所用的端点授权，不能替代任务绑定或稳定打开引用。传入 fd 的整数不会随引用缓存固定到某个打开对象。Direct Dispatch 与 Direct Call 均须由目标服务入口按 §2.1 核验原任务和本跳直接调用者。每次下游调用使用当前服务自己的授权与受权任务子会话。原任务身份、最外层预算来源与本跳主体分别核验。它们不采用 060F 的三字格式，方法号、值区上限、UnixError 和结果不变。

- P1 的 which=0 取当前任务视图的 PID。入口核验和读取都能在本地有界、无分配地完成且已获准时，可走 Direct Call。此时沿用前端的 G、M、P 和栈，由前端支付 CPU 预算。有效主体和 CSpace 属于 unix-process。PID 来自已认证的任务会话，不能由当前线程或有效主体推断。
- F1、F2 的普通值区均为 20 字节，允许用 Direct Dispatch 交付三个类型化值。目标服务仍须定位打开引用、核验访问方向并按实际进度结算。需要异步子调用、访存缺页或 I/O 等待的处理不得走 Direct Call。后续借用按 §2.3 另行授权。

## 3 P　glenda.unix.Process@1.0.0

归属 `unix-process`。Unix 进程、线程组、会话、凭据、信号及进程控制。执行权与用量来自执行体，终端、文件表和地址空间各有唯一宿主。

| 键 | 稳定方法签名 | 值区字节 | 来源名或控制入口 | 语义与分派 |
| --- | --- | ---: | --- | --- |
| P1 | `1 identity(which u32) -> i64 ! UnixError` | 4 | getpid、gettid、getppid、getpgrp | 按 which 区分。返回所属视图的进程、线程、父进程或本组号，不能返回执行体内部 ID |
| P2 | `2 fork(mode u32) -> i64 ! UnixError` | 4 | fork、vfork | fork 为 0，vfork 为 1。子进程按原继续点返回 0，vfork 父线程等待 |
| P3 | `3 spawn(flags u64, stack u64, ptid u64, ctid u64, tls u64, args u64, size u64) -> i64 ! UnixError` | 56 | clone、clone3 | 旧式五参数或扩展记录，核对共享粒度、TLS、父子写回、退出通知及 pidfd |
| P4 | `4 exec(dir i32, path u64, argv u64, env u64, flags u32) -> () ! UnixError` | 32 | execve、execveat | 非 at 形式取当前目录和零标志，成功替换映像且不返回旧现场 |
| P5 | `5 terminate(code i32, scope u32) -> () ! UnixError` | 8 | exit、exit_group | 按 scope 区分。线程或线程组退出，完成 clear_child_tid 与等待者通知 |
| P6 | `6 wait(selector i32, id i32, options u32, status u64, usage u64) -> i64 ! UnixError` | 28 | wait4、waitid | 区分 PID、进程组和 pidfd，按接口写回 status 或 siginfo，保留 WNOWAIT |
| P7 | `7 group(pid i32) -> i32 ! UnixError` | 4 | getpgid | 查指定进程所在组，零查自己 |
| P8 | `8 set_group(pid i32, group i32) -> () ! UnixError` | 8 | setpgid | 校验同一会话、父子关系和执行状态 |
| P9 | `9 session(pid i32) -> i32 ! UnixError` | 4 | getsid | 查询会话 |
| P10 | `10 new_session() -> i32 ! UnixError` | 0 | setsid | 校验进程组首领，更新会话和控制终端关系 |
| P11 | `11 credential(which u32) -> u32 ! UnixError` | 4 | getuid、geteuid、getgid、getegid | 按 which 区分。按真实、有效和用户、组选择 |
| P12 | `12 credentials(which u32, real u64, effective u64, saved u64) -> () ! UnixError` | 28 | getresuid、getresgid | 按 which 区分。分别写回三种 ID，逐项检查输出地址 |
| P13 | `13 set_ids(which u32, real u32, effective u32, saved u32) -> () ! UnixError` | 16 | setuid、setgid、setreuid、setregid、setresuid、setresgid | 按 which 区分。保留不同入口的保存 ID 更新与不变哨兵规则 |
| P14 | `14 set_fs_id(which u32, number u32) -> u32 ! UnixError` | 8 | setfsuid、setfsgid | 按 which 区分。返回先前文件系统身份 |
| P15 | `15 groups(action u32, count i32, list u64) -> i32 ! UnixError` | 16 | getgroups、setgroups | 按 action 区分。查询、取回或设置附加组，遵守命名空间限制 |
| P16 | `16 capabilities(action u32, header u64, data u64) -> () ! UnixError` | 20 | capget、capset | 按 action 区分。按版本与凭据处理，不能签发 Glenda 资源能力 |
| P17 | `17 limit(pid i32, resource u32, new_value u64, old u64) -> () ! UnixError` | 24 | getrlimit、setrlimit、prlimit64 | 对应空入参或出参，强制进程及分区上限 |
| P18 | `18 accounting(who i32, usage u64) -> () ! UnixError` | 12 | getrusage | 使用执行体结算的本任务、子进程或线程用量 |
| P19 | `19 times(result_addr u64) -> i64 ! UnixError` | 8 | times | CPU 统计与 ticks 换算 |
| P20 | `20 priority(which i32, who i32) -> i32 ! UnixError` | 8 | getpriority | 查优先级，Linux 前端转换原始内核返回值 |
| P21 | `21 set_priority(which i32, who i32, priority i32) -> () ! UnixError` | 12 | setpriority | 核验对象范围和提高优先级权限 |
| P22 | `22 yield() -> () ! UnixError` | 0 | sched_yield | 交回当前执行机会，不借用服务线程预算 |
| P23 | `23 sched_policy(pid i32) -> i32 ! UnixError` | 4 | sched_getscheduler | 查询可见调度类别 |
| P24 | `24 sched_param(pid i32, param u64) -> () ! UnixError` | 12 | sched_getparam | 读取参数 |
| P25 | `25 set_sched(pid i32, policy i32, param u64) -> i32 ! UnixError` | 16 | sched_setscheduler | 设置策略，由执行体核验预算并保留受支持范围 |
| P26 | `26 sched_bound(policy i32, which u32) -> i32 ! UnixError` | 8 | sched_get_priority_max、sched_get_priority_min | 按 which 区分。查合法优先级上界或下界 |
| P28 | `28 affinity(action u32, pid i32, size u64, set u64) -> i64 ! UnixError` | 24 | sched_setaffinity、sched_getaffinity | 按 action 区分。与可用核和域配额相交，区分原始返回长度 |
| P29 | `29 sched_attr(action u32, pid i32, attr u64, size u32, flags u32) -> () ! UnixError` | 24 | sched_setattr、sched_getattr | 按 action 区分。版本化调度属性与保留字段校验 |
| P30 | `30 io_priority(action u32, which i32, who i32, priority i32) -> i32 ! UnixError` | 16 | ioprio_set、ioprio_get | 按 action 区分。按目标对象查询或调整 I/O 优先级 |
| P31 | `31 signal(target i32, tid i32, sig i32, scope u32, info u64, flags u32) -> () ! UnixError` | 28 | kill、tkill、tgkill、rt_sigqueueinfo、rt_tgsigqueueinfo、pidfd_send_signal | 按 scope 区分。进程、进程组、线程或 pidfd、校验发送权、线程组、信号零和队列负载 |
| P32 | `32 signal_action(sig i32, action u64, old u64, size u64) -> () ! UnixError` | 28 | rt_sigaction | 信号处置、掩码、恢复器和不可捕获信号 |
| P33 | `33 signal_mask(how i32, set u64, old u64, size u64) -> () ! UnixError` | 28 | rt_sigprocmask | 每线程掩码与原子更新 |
| P34 | `34 signal_pending(set u64, size u64) -> () ! UnixError` | 16 | rt_sigpending | 线程和进程待处理信号 |
| P35 | `35 signal_wait(set u64, info u64, timeout u64, size u64) -> i32 ! UnixError` | 32 | rt_sigtimedwait | 同步取一项，交付与超时互斥 |
| P36 | `36 suspend(mask u64, size u64) -> () ! UnixError` | 16 | pause、rt_sigsuspend | 有掩码时原子替换、等待并恢复，保留中断结果 |
| P37 | `37 altstack(new_value u64, old u64) -> () ! UnixError` | 16 | sigaltstack | 校验备用栈并保持执行中状态 |
| P38 | `38 tid_exit(address u64) -> i32 ! UnixError` | 8 | set_tid_address | 设置退出清零地址，返回 TID |
| P39 | `39 pid_handle(pid i32, flags u32) -> i32 ! UnixError` | 8 | pidfd_open | 按进程实例创建稳定引用，FD 安装由 Files 完成 |
| P40 | `40 personality(value u64) -> i32 ! UnixError` | 8 | personality | 兼容行为按当前前端扩展解释，拒绝未授权的地址策略 |
| P41 | `41 proc_control(option u32, arg1 u64, arg2 u64, arg3 u64, arg4 u64) -> i64 ! UnixError` | 36 | prctl | 逐选项解释，不将未知选项当成功 |
| P42 | `42 trace(operation u64, pid i32, address u64, data u64) -> i64 ! UnixError` | 28 | ptrace | 进程控制关系与协议归进程服务，寄存器和停止格式由前端转换 |
| P43 | `43 environment(action u32, flags u64, descriptor i32) -> () ! UnixError` | 16 | unshare、setns | 按 action 区分。环境内的命名空间视图，绝不跨分区提权 |
| P44 | `44 host_info(result_addr u64) -> () ! UnixError` | 8 | uname | 返回当前环境内的系统名和机器名 |
| P45 | `45 set_host_name(which u32, buf u64, len u64) -> () ! UnixError` | 20 | sethostname、setdomainname | 按 which 区分。改当前获权的 UTS 视图，不改宿主 |
| P46 | `46 system_info(result_addr u64) -> () ! UnixError` | 8 | sysinfo | 由域、内存与时钟服务提供可见统计 |

## 4 F　glenda.unix.Files@1.0.0

归属 `unix-files`。FD 表、Unix 路径上下文和文件接口转换。打开对象和共享偏移归通用文件服务。

| 键 | 稳定方法签名 | 值区字节 | 来源名或控制入口 | 语义与分派 |
| --- | --- | ---: | --- | --- |
| F1 | `1 read(fd i32, dst u64, count u64) -> u64 ! UnixError` | 20 | read | 凭任务会话解析 fd，按共享位置读，返回实际进度 |
| F2 | `2 write(fd i32, src u64, count u64) -> u64 ! UnixError` | 20 | write | 含追加、短写和断管信号 |
| F3 | `3 open_at(dir i32, path u64, flags u64, mode u32, resolve u64) -> i32 ! UnixError` | 32 | open、creat、openat、openat2 | 非 at 用当前目录，creat 补创建、截断和只写，openat2 核对 how 和 resolve |
| F4 | `4 close(fd i32) -> () ! UnixError` | 4 | close | 原子摘除单个 fd，对在途引用保持保活 |
| F5 | `5 close_range(first u32, last u32, flags u32) -> () ! UnixError` | 12 | close_range | 按范围关闭、独立化表或只设置 CLOEXEC |
| F6 | `6 duplicate(old i32, target i32, how u32, flags u32) -> i32 ! UnixError` | 16 | dup、dup2、dup3 | 按 how 区分。how 取 0、1、2 对应 dup、dup2、dup3，校验同号与 CLOEXEC |
| F7 | `7 duplicate_from(pidfd i32, fd i32, flags u32) -> i32 ! UnixError` | 12 | pidfd_getfd | 验证进程访问权，引用相同打开对象 |
| F8 | `8 seek(fd i32, offset i64, whence i32) -> i64 ! UnixError` | 16 | lseek | 共享偏移由打开对象唯一维护 |
| F9 | `9 pread(fd i32, dst u64, count u64, offset i64) -> u64 ! UnixError` | 28 | pread64 | 定位读不改变共享偏移 |
| F10 | `10 pwrite(fd i32, src u64, count u64, offset i64) -> u64 ! UnixError` | 28 | pwrite64 | 定位写，Linux 追加差异由前端选择 |
| F11 | `11 vector_io(fd i32, vec u64, n i32, offset i64, flags u32, form u32) -> u64 ! UnixError` | 32 | readv、writev、preadv、pwritev、preadv2、pwritev2 | 按 form 区分。分清方向、位置参数和 v2 偏移 −1，合并拆开的偏移字，校验 iovec 及 RWF |
| F12 | `12 transfer(src i32, in_pos u64, dst i32, out_pos u64, count u64, flags u32, form u32) -> u64 ! UnixError` | 40 | sendfile、splice、tee、copy_file_range | 按 form 区分。校验管道端、偏移写回、自重叠和部分进度，tee 不消耗源 |
| F14 | `14 control(fd i32, cmd u32, arg u64) -> i64 ! UnixError` | 16 | fcntl | 按命令区分描述符标志、打开状态、锁和复制 |
| F15 | `15 device_control(fd i32, request u64, arg u64) -> i64 ! UnixError` | 20 | ioctl | 按类型转发终端、网络或获准设备控制，未知命令按对象报错 |
| F16 | `16 lock(fd i32, op i32) -> () ! UnixError` | 8 | flock | 打开对象级锁与等待 |
| F17 | `17 sync_fd(fd i32, scope u32) -> () ! UnixError` | 8 | fsync、fdatasync、syncfs | 按 scope 区分。数据、元数据与卷级持久化分别检查 |
| F18 | `18 sync_all() -> () ! UnixError` | 0 | sync | 提交全部获权挂载的写回 |
| F19 | `19 sync_range(fd i32, off i64, len i64, flags u32) -> () ! UnixError` | 24 | sync_file_range | 分开等待前、发起写回和等待后 |
| F20 | `20 truncate(dir i32, path u64, size i64, by_fd bool) -> () ! UnixError` | 21 | truncate、ftruncate | 路径与 fd 入口，协调页缓存、文件映射和稀疏扩展 |
| F21 | `21 allocate(fd i32, mode u32, off i64, len i64) -> () ! UnixError` | 24 | fallocate | 分配、保留长度、打洞等按实际卷能力核验 |
| F22 | `22 advise(fd i32, off i64, len i64, advice i32) -> () ! UnixError` | 24 | fadvise64、readahead | 明确提示或预读范围，返回原始 ABI 结果 |
| F23 | `23 stat_at(dir i32, path u64, flags u32, mask u32, result_addr u64, form u32) -> () ! UnixError` | 32 | stat、fstat、lstat、newfstatat、statx | 按 form 区分。明确跟随、空路径、fd 及请求字段掩码，选择返回记录 |
| F24 | `24 fs_stats(dir i32, path u64, result_addr u64, form u32) -> () ! UnixError` | 24 | statfs、fstatfs | 按 form 区分。解析路径或 fd，仅反映可见卷 |
| F25 | `25 access_at(dir i32, path u64, mode u32, flags u32) -> () ! UnixError` | 20 | access、faccessat、faccessat2 | 真实和有效身份、链接跟随和空路径 |
| F26 | `26 entries(fd i32, buf u64, len u32, form u32) -> i64 ! UnixError` | 20 | getdents、getdents64 | 按 form 区分。保持目录位置、记录对齐与下一项 cookie |
| F27 | `27 cwd(dst u64, count u64) -> u64 ! UnixError` | 16 | getcwd | 根边界、不可达路径及终止字节 |
| F28 | `28 change_dir(dir i32, path u64, by_fd bool) -> () ! UnixError` | 13 | chdir、fchdir | 维护当前目录引用，独立于字符串缓存 |
| F29 | `29 change_root(path u64) -> () ! UnixError` | 8 | chroot | 只允许在现有分区视图内收窄 |
| F30 | `30 make_dir(dir i32, path u64, mode u32) -> () ! UnixError` | 16 | mkdir、mkdirat | 按父目录创建，应用 umask 与继承属性 |
| F31 | `31 make_node(dir i32, path u64, mode u32, device u64) -> () ! UnixError` | 24 | mknod、mknodat | FIFO 与特种文件，设备节点不产生设备授权 |
| F32 | `32 unlink_at(dir i32, path u64, flags u32) -> () ! UnixError` | 16 | unlink、unlinkat、rmdir | 区分目录删除，打开引用存续 |
| F33 | `33 rename_at(olddir i32, oldpath u64, newdir i32, newpath u64, flags u32) -> () ! UnixError` | 28 | rename、renameat、renameat2 | 同卷原子替换、不覆盖或交换，跨卷按目标语义失败 |
| F34 | `34 link_at(olddir i32, oldpath u64, newdir i32, newpath u64, flags u32) -> () ! UnixError` | 28 | link、linkat | 硬链接、计数、跟随和源资格 |
| F35 | `35 symlink_at(text u64, dir i32, path u64) -> () ! UnixError` | 20 | symlink、symlinkat | 保存链接内容，建立时不解析目标 |
| F36 | `36 readlink_at(dir i32, path u64, buf u64, count u64) -> u64 ! UnixError` | 28 | readlink、readlinkat | 不自动追加终止符，按实际容量截断 |
| F37 | `37 chmod_at(dir i32, path u64, mode u32, flags u32, form u32) -> () ! UnixError` | 24 | chmod、fchmod、fchmodat | 按 form 区分。文件或路径，校验标志与所有权 |
| F38 | `38 chown_at(dir i32, path u64, uid u32, gid u32, flags u32, form u32) -> () ! UnixError` | 28 | chown、fchown、lchown、fchownat | 按 form 区分。处理不变哨兵、链接跟随和 setid 清除 |
| F39 | `39 mask(value u32) -> u32 ! UnixError` | 4 | umask | 交换创建掩码，遵循共享 FS 上下文 |
| F40 | `40 times_at(dir i32, path u64, times u64, flags u32, form u32) -> () ! UnixError` | 28 | utime、utimes、futimesat、utimensat | 按 form 区分。转换秒、微秒或纳秒，处理 NOW 和 OMIT |
| F41 | `41 xattr(dir i32, path u64, name u64, data u64, size u64, flags u32, form u32, at_flags u32) -> i64 ! UnixError` | 48 | setxattr、lsetxattr、fsetxattr、getxattr、lgetxattr、fgetxattr、listxattr、llistxattr、flistxattr、removexattr、lremovexattr、fremovexattr | 按 form 区分。路径、fd 或不跟随入口按属性域、长度和权限处理 |
| F42 | `42 mount(source u64, path u64, fs u64, flags u64, data u64) -> () ! UnixError` | 40 | mount | 环境内挂载，核对来源授权与传播规则 |
| F43 | `43 unmount(path u64, flags u32) -> () ! UnixError` | 12 | umount2 | 更新命名视图，延迟拆离不等于物理资源可释放 |
| F44 | `44 pivot(newroot u64, oldroot u64) -> () ! UnixError` | 16 | pivot_root | 原子切换根与保留旧视图 |
| F47 | `47 mem_file(name u64, flags u32) -> i32 ! UnixError` | 12 | memfd_create | 匿名文件和封印 |

## 5 W　glenda.unix.Wait@1.0.0

归属 `unix-wait`。Unix 等待集合、IPC 命名规则和登记关系。实际通道、时钟、内存键与唤醒归执行体。

| 键 | 稳定方法签名 | 值区字节 | 来源名或控制入口 | 语义与分派 |
| --- | --- | ---: | --- | --- |
| W1 | `1 pipe(pair u64, flags u32) -> () ! UnixError` | 12 | pipe、pipe2 | 原子分配与安装两端，输出失败撤销未交付描述符 |
| W2 | `2 poll(fds u64, n u64, timeout u64, mask u64, size u64, form u32) -> i32 ! UnixError` | 44 | poll、ppoll | 按 form 区分。逐项核对 revents，区分毫秒和 timespec，掩码与挂起原子 |
| W3 | `3 select(n i32, reads u64, writes u64, except u64, timeout u64, mask u64, form u32) -> i32 ! UnixError` | 48 | select、pselect6 | 按 form 区分。位集输入输出，原子信号掩码，区分原始内核超时回写 |
| W4 | `4 epoll_new(flags u32, size i32, form u32) -> i32 ! UnixError` | 12 | epoll_create、epoll_create1 | 按 form 区分。校验旧版 size，新版标志及 fd 分配 |
| W5 | `5 epoll_update(set i32, op i32, fd i32, event u64) -> () ! UnixError` | 20 | epoll_ctl | 注册的是打开对象及 fd 组合，维护边沿与一次性状态 |
| W6 | `6 epoll_wait(set i32, events u64, n i32, timeout u64, mask u64, size u64, form u32) -> i32 ! UnixError` | 44 | epoll_wait、epoll_pwait、epoll_pwait2 | 按 form 区分。有界输出、超时及原子替换信号掩码 |
| W7 | `7 futex(addr u64, op u32, value u32, timeout u64, addr2 u64, value3 u32) -> i64 ! UnixError` | 36 | futex | 从内存对象取得键和代次，原子比较、入队、唤醒或重排 |
| W8 | `8 robust_set(head u64, size u64) -> () ! UnixError` | 16 | set_robust_list | 保存线程级表头与长度 |
| W9 | `9 robust_get(tid i32, head u64, size u64) -> () ! UnixError` | 20 | get_robust_list | 取得获权线程的注册值 |
| W10 | `10 event_fd(initial u32, flags u32) -> i32 ! UnixError` | 8 | eventfd、eventfd2 | 计数与阻塞、信号量模式及 CLOEXEC |
| W11 | `11 signal_fd(fd i32, mask u64, size u64, flags u32) -> i32 ! UnixError` | 24 | signalfd、signalfd4 | 从当前任务信号状态读取事件 |
| W12 | `12 watch_new(flags u32) -> i32 ! UnixError` | 4 | inotify_init、inotify_init1 | 分配事件队列和 fd |
| W13 | `13 watch_add(fd i32, path u64, mask u32) -> i32 ! UnixError` | 16 | inotify_add_watch | 解析路径，在受权对象上登记 |
| W14 | `14 watch_remove(fd i32, watch i32) -> () ! UnixError` | 8 | inotify_rm_watch | 按代次移除，处理迟到事件 |
| W15 | `15 shm_open(key i32, size u64, flags u32) -> i32 ! UnixError` | 16 | shmget | IPC 视图内分配共享段 |
| W16 | `16 shm_attach(id i32, addr u64, flags u32) -> u64 ! UnixError` | 16 | shmat | 地址空间映射与附接计数 |
| W17 | `17 shm_detach(addr u64) -> () ! UnixError` | 8 | shmdt | 撤映射并按引用延迟删除 |
| W18 | `18 shm_control(id i32, cmd i32, buf u64) -> i64 ! UnixError` | 16 | shmctl | 控制和权限按当前 IPC 视图 |
| W19 | `19 sem_open(key i32, n i32, flags u32) -> i32 ! UnixError` | 12 | semget | 计数及集合上限 |
| W20 | `20 sem_apply(id i32, ops u64, n u64, timeout u64) -> () ! UnixError` | 28 | semop、semtimedop | 操作向量原子检查，等待和中断 |
| W21 | `21 sem_control(id i32, index i32, cmd i32, arg u64) -> i64 ! UnixError` | 20 | semctl | 区分数值、数组和控制结构 |
| W22 | `22 msg_open(key i32, flags u32) -> i32 ! UnixError` | 8 | msgget | 按 IPC 视图安装队列 |
| W23 | `23 msg_send(id i32, data u64, size u64, flags u32) -> () ! UnixError` | 24 | msgsnd | 消息类型和长度、队列满与中断 |
| W24 | `24 msg_recv(id i32, data u64, size u64, kind i64, flags u32) -> i64 ! UnixError` | 32 | msgrcv | 选择符合类型的项并按约定截断 |
| W25 | `25 msg_control(id i32, cmd i32, buf u64) -> i64 ! UnixError` | 16 | msgctl | 管理队列和权限，移除时唤醒 |
| W26 | `26 mq_open(name u64, flags u32, mode u32, attr u64) -> i32 ! UnixError` | 24 | mq_open | 创建或访问命名队列 |
| W27 | `27 mq_unlink(name u64) -> () ! UnixError` | 8 | mq_unlink | 删除名字，已打开对象按引用存活 |
| W28 | `28 aio_setup(n u32, ctx u64) -> () ! UnixError` | 12 | io_setup | 建立有界 AIO 上下文 |
| W29 | `29 aio_destroy(ctx u64) -> () ! UnixError` | 8 | io_destroy | 阻止新提交，排空旧操作 |
| W30 | `30 aio_get(ctx u64, min i64, max i64, events u64, timeout u64) -> i64 ! UnixError` | 40 | io_getevents | 已完成优先，遵守计数和期限 |
| W31 | `31 aio_submit(ctx u64, n i64, vec u64) -> i64 ! UnixError` | 24 | io_submit | 只受理已核验前缀 |
| W32 | `32 aio_cancel(ctx u64, op u64, result u64) -> () ! UnixError` | 24 | io_cancel | 取消与实际完成只能结算一次 |

## 6 N　glenda.unix.Socket@1.0.0

归属 `unix-socket`。Unix 套接字语义和控制消息。连接、收发与路由归通用网络服务。

| 键 | 稳定方法签名 | 值区字节 | 来源名或控制入口 | 语义与分派 |
| --- | --- | ---: | --- | --- |
| N1 | `1 socket(family i32, kind u32, proto i32) -> i32 ! UnixError` | 12 | socket | 类型与标志分离，分配 socket 和 fd |
| N2 | `2 pair(family i32, kind u32, proto i32, result_addr u64) -> () ! UnixError` | 20 | socketpair | 成对安装并统一失败清理 |
| N3 | `3 bind(fd i32, addr u64, len u32) -> () ! UnixError` | 16 | bind | 解析本域地址或网络地址 |
| N4 | `4 connect(fd i32, addr u64, len u32) -> () ! UnixError` | 16 | connect | 非阻塞连接与完成错误 |
| N5 | `5 listen(fd i32, backlog i32) -> () ! UnixError` | 8 | listen | 排队上限和监听转换 |
| N6 | `6 accept(fd i32, addr u64, lenptr u64, flags u32) -> i32 ! UnixError` | 24 | accept、accept4 | 读取对端并安装独立新 fd，标志不从监听者盲目复制 |
| N7 | `7 address(fd i32, addr u64, lenptr u64, which u32) -> () ! UnixError` | 24 | getsockname、getpeername | 按 which 区分。输入容量与实际地址长度分开 |
| N8 | `8 option(fd i32, level i32, name i32, value u64, length u64, action u32) -> () ! UnixError` | 32 | setsockopt、getsockopt | 按 action 区分。设置时为长度，读时为长度指针，SO_ERROR 只消费一次 |
| N9 | `9 send(fd i32, buf u64, size u64, flags u32, dest u64, len u32) -> u64 ! UnixError` | 36 | sendto | 数据报和流分别处理短写及信号 |
| N10 | `10 receive(fd i32, buf u64, size u64, flags u32, source u64, lenptr u64) -> u64 ! UnixError` | 40 | recvfrom | 处理地址、截断、窥视和 EOF |
| N11 | `11 message(fd i32, message u64, flags u32, action u32) -> i64 ! UnixError` | 20 | sendmsg、recvmsg | 按 action 区分。核验分段、地址、控制消息与 Unix 权限传递 |
| N12 | `12 many(fd i32, messages u64, n u32, flags u32, timeout u64, action u32) -> i32 ! UnixError` | 32 | sendmmsg、recvmmsg | 按 action 区分。逐消息进度，保留已完成前缀及超时 |
| N13 | `13 shutdown(fd i32, direction i32) -> () ! UnixError` | 8 | shutdown | 维护半关闭与后续就绪 |

## 7 T　glenda.unix.Terminal@1.0.0

归属 `unix-terminal`。控制终端、会话、作业控制和行规程。设备和字符队列由控制台提供者持有。

| 键 | 稳定方法签名 | 值区字节 | 来源名或控制入口 | 语义与分派 |
| --- | --- | ---: | --- | --- |
| T1 | `1 get_attributes(fd i32, result_addr u64) -> () ! UnixError` | 12 | F15 ioctl | 读取当前终端属性 |
| T2 | `2 set_attributes(fd i32, when u32, attrs u64) -> () ! UnixError` | 16 | F15 ioctl | 立即、等待排空或排空后丢输入 |
| T3 | `3 window_get(fd i32, result_addr u64) -> () ! UnixError` | 12 | F15 ioctl | 终端窗口尺寸 |
| T4 | `4 window_set(fd i32, size u64) -> () ! UnixError` | 12 | F15 ioctl | 改变尺寸后向前台组发布 SIGWINCH |
| T5 | `5 foreground(fd i32) -> i32 ! UnixError` | 4 | F15 ioctl | 查前台进程组 |
| T6 | `6 set_foreground(fd i32, group i32) -> () ! UnixError` | 8 | F15 ioctl | 检查控制终端、会话与作业控制 |
| T7 | `7 controlling(fd i32, action u32, flags u32) -> () ! UnixError` | 12 | F15 ioctl | 绑定或脱离控制终端 |
| T8 | `8 flush(fd i32, direction u32) -> () ! UnixError` | 8 | F15 ioctl | 按方向清理等待数据 |
| T9 | `9 drain(fd i32) -> () ! UnixError` | 4 | F15 ioctl | 等待输出完成并可被信号中断 |
| T10 | `10 pty(fd i32, cmd u32, arg u64) -> i64 ! UnixError` | 16 | F15 ioctl | 主从端编号、锁定与从端打开 |
| T11 | `11 flow(fd i32, op u32) -> () ! UnixError` | 8 | F15 ioctl | 暂停、恢复和控制字符 |
| T12 | `12 break_control(fd i32, op u32, duration u32) -> () ! UnixError` | 12 | F15 ioctl | 串口 break 与不支持时的错误 |
| T13 | `13 session_id(fd i32) -> i32 ! UnixError` | 4 | F15 ioctl | 查询控制会话 |
| T14 | `14 queues(fd i32, which u32, result_addr u64) -> () ! UnixError` | 16 | F15 ioctl | 输入和输出排队量 |

## 8 M　glenda.unix.Memory@1.0.0

归属 `unix-process`。进程地址空间的 Unix 视图。真正的分页、映射、CoW 和固定均归内存服务。

| 键 | 稳定方法签名 | 值区字节 | 来源名或控制入口 | 语义与分派 |
| --- | --- | ---: | --- | --- |
| M1 | `1 map(addr u64, len u64, prot u32, flags u32, fd i32, offset u64) -> u64 ! UnixError` | 36 | mmap | 私有或共享、匿名或文件、固定地址与偏移对齐 |
| M2 | `2 protect(addr u64, len u64, prot u32) -> () ! UnixError` | 20 | mprotect | 检查权限和分段后修改，保持写时复制 |
| M3 | `3 unmap(addr u64, len u64) -> () ! UnixError` | 16 | munmap | 按区间拆分、撤销，防止旧缺页重建 |
| M4 | `4 heap(end u64) -> u64 ! UnixError` | 8 | brk | 服务结果为实际断点，Linux 前端在扩展失败时返回原断点 |
| M5 | `5 remap(addr u64, old_size u64, new_size u64, flags u32, dst u64) -> u64 ! UnixError` | 36 | mremap | 固定地址和可迁移区域 |
| M6 | `6 sync(addr u64, len u64, flags u32) -> () ! UnixError` | 20 | msync | 脏页与文件后端的一致范围 |
| M7 | `7 resident(addr u64, len u64, result_addr u64) -> () ! UnixError` | 24 | mincore | 每页一个驻留结果，不能泄露未授权页 |
| M8 | `8 advise(addr u64, len u64, advice i32) -> () ! UnixError` | 20 | madvise | 按区域和后端检查提示 |
| M9 | `9 lock(addr u64, len u64, flags u32, action u32) -> () ! UnixError` | 24 | mlock、mlock2、munlock、mlockall、munlockall | 按 action 区分。逐段或全空间，配额和权限独立检查 |
| M10 | `10 locality(action u32, addr u64, len u64, mode u64, nodes u64, max u64, flags u32) -> () ! UnixError` | 48 | mbind、set_mempolicy、get_mempolicy | 按 action 区分。查询时 mode 是输出引用，单节点视图也要核对参数 |
| M11 | `11 transfer(pid i32, local u64, nlocal u64, remote u64, nremote u64, flags u64, action u32) -> i64 ! UnixError` | 48 | process_vm_readv、process_vm_writev | 按 action 区分。双方授权、方向、向量边界和短完成 |
| M12 | `12 barrier(command i32, flags u32, cpu i32) -> i32 ! UnixError` | 12 | membarrier | 先查询注册能力，跨核实施或按真实支持拒绝 |

## 9 C　glenda.unix.Clock@1.0.0

归属 `unix-wait`。时间、定时事件及少量环境查询适配。读取相应通用服务的权威值。

| 键 | 稳定方法签名 | 值区字节 | 来源名或控制入口 | 语义与分派 |
| --- | --- | ---: | --- | --- |
| C1 | `1 now(clock i32, result_addr u64, zone u64, form u32) -> i64 ! UnixError` | 24 | time、gettimeofday、clock_gettime、clock_getres | 按 form 区分。选择精度、记录与时钟域，time 可回传秒数 |
| C2 | `2 set(clock i32, value u64) -> () ! UnixError` | 12 | clock_settime | 检查时钟可调性与环境权限 |
| C3 | `3 sleep(clock i32, flags u32, req u64, remain u64, form u32) -> () ! UnixError` | 28 | nanosleep、clock_nanosleep | 按 form 区分。绝对或相对截止，中断剩余量及重启规则 |
| C4 | `4 interval(which i32, new_value u64, old u64, form u32) -> () ! UnixError` | 24 | getitimer、setitimer | 按 form 区分。进程实时时钟或用量时钟 |
| C5 | `5 alarm(seconds u32) -> u32 ! UnixError` | 4 | alarm | 与实时间隔定时器同一状态，返回剩余秒 |
| C6 | `6 timer_new(clock i32, event u64, result_addr u64) -> () ! UnixError` | 20 | timer_create | 环境内编号与通知目标 |
| C7 | `7 timer_set(timer i32, flags u32, new_value u64, old u64) -> () ! UnixError` | 24 | timer_settime | 设定初值、周期与旧值 |
| C8 | `8 timer_get(timer i32, result_addr u64) -> () ! UnixError` | 12 | timer_gettime | 读取剩余值和周期 |
| C9 | `9 overrun(timer i32) -> i32 ! UnixError` | 4 | timer_getoverrun | 读取已交付项的超限计数 |
| C10 | `10 timer_delete(timer i32) -> () ! UnixError` | 4 | timer_delete | 撤销定时器并排空旧回调 |
| C11 | `11 timer_fd(clock i32, flags u32) -> i32 ! UnixError` | 8 | timerfd_create | 创建可等待对象并交文件服务装入 |
| C12 | `12 timer_fd_set(fd i32, flags u32, new_value u64, old u64) -> () ! UnixError` | 24 | timerfd_settime | 定时器重设、取消与旧值 |
| C13 | `13 timer_fd_get(fd i32, result_addr u64) -> () ! UnixError` | 12 | timerfd_gettime | 读取当前状态 |
| C14 | `14 cpu(cpu u64, node u64, cache u64) -> () ! UnixError` | 24 | getcpu | 执行位置快照，不能返回承载服务的 CPU |
| C15 | `15 random(buf u64, size u64, flags u32) -> i64 ! UnixError` | 20 | getrandom | 后端必须为可靠随机源，未就绪按阻塞或非阻塞语义执行 |

## 10 X　glenda.linux.LinuxExt@1.0.0

归属 `linux-persona`。只在 Linux 前端内解释的扩展或特殊恢复动作，不强迫未来原生程序采用。此表为稳定的扩展契约，不引入再入式自调用。

| 键 | 稳定方法签名 | 值区字节 | 来源名或控制入口 | 语义与分派 |
| --- | --- | ---: | --- | --- |
| X1 | `1 signal_return() -> () ! UnixError` | 0 | rt_sigreturn | Linux 验用户帧，恢复普通与扩展寄存器，成功不再写返回值 |
| X2 | `2 log_control(action i32, buf u64, len i32) -> i32 ! UnixError` | 16 | syslog | 仅本环境可见日志与虚拟化控制 |
| X3 | `3 arch_control(cmd i32, value u64) -> i64 ! UnixError` | 12 | arch_prctl | AMD64 FS、GS 等体系状态，写回目标用户上下文 |
| X4 | `4 reserved_test(a u64, b u64, c u64, d u64, e u64) -> i64 ! UnixError` | 40 | afs_syscall | 核对 Sentry 默认测试开关关闭时的 ENOSYS，生产禁止调试触发器 |
| X5 | `5 restart() -> () ! UnixError` | 0 | restart_syscall | 仅使用原线程受控重启记录，不重放已完成工作 |
| X6 | `6 key_control(cmd i32, a u64, b u64, c u64, d u64) -> i64 ! UnixError` | 36 | keyctl | 会话密钥环语义，范围受环境限制 |
| X7 | `7 syscall_filter(op u32, flags u32, arg u64) -> i64 ! UnixError` | 16 | seccomp | 在 Linux 分派之前按所装过滤器检查，不能改变宿主权限 |
| X8 | `8 filter_object(cmd u32, attr u64, len u32) -> i64 ! UnixError` | 16 | bpf | 只处理环境内获准的命令和对象，不能执行任意宿主程序 |
| X9 | `9 rseq(area u64, len u32, flags u32, sig u32) -> () ! UnixError` | 20 | rseq | 按线程登记，迁核和信号返回时验证临界区 |
| X10 | `10 ring_new(entries u32, params u64) -> i32 ! UnixError` | 12 | io_uring_setup | Linux 可见队列另行建模，不暴露 Glenda 原生环 |
| X11 | `11 ring_enter(fd i32, submit u32, min u32, flags u32, arg u64, size u64) -> i32 ! UnixError` | 32 | io_uring_enter | 处理被支持的操作、已提交前缀和等待 |
| X12 | `12 tree(dir i32, path u64, flags u32) -> i32 ! UnixError` | 16 | open_tree | 受控挂载树引用 |
| X13 | `13 move_mount(from i32, path1 u64, to i32, path2 u64, flags u32) -> () ! UnixError` | 28 | move_mount | 视图内移动挂载点 |
| X14 | `14 fs_context(name u64, flags u32) -> i32 ! UnixError` | 12 | fsopen | 建立文件系统上下文 |
| X15 | `15 fs_config(fd i32, cmd u32, key u64, value u64, aux i32) -> () ! UnixError` | 28 | fsconfig | 校验选项与创建阶段 |
| X16 | `16 fs_mount(fd i32, flags u32, attrs u32) -> i32 ! UnixError` | 12 | fsmount | 从已配置上下文建挂载 |
| X17 | `17 mount_attr(dir i32, path u64, flags u32, attr u64, size u64) -> () ! UnixError` | 32 | mount_setattr | 挂载属性、长度与传播限制 |
| X18 | `18 sandbox_new(attr u64, size u64, flags u32) -> i32 ! UnixError` | 20 | landlock_create_ruleset | 规则集版本与权限上限 |
| X19 | `19 sandbox_add(fd i32, kind u32, attr u64, flags u32) -> () ! UnixError` | 20 | landlock_add_rule | 只能收窄获准范围 |
| X20 | `20 sandbox_apply(fd i32, flags u32) -> () ! UnixError` | 8 | landlock_restrict_self | 只限制调用者及相应后代 |

## 11 终端转换、可选增强和一致性验收

1. ioctl 的终端命令由 F15 查到稳定文件实例后经 T 组执行。TCGETS、TCSETS 系列归 T1、T2，TIOCGWINSZ 与 TIOCSWINSZ 归 T3、T4，前台组查询和设置归 T5、T6，取得或脱离控制终端归 T7，冲刷、排空、流控和 break 归 T8、T9、T11、T12，PTY 管理归 T10，TIOCGSID 归 T13，输入与输出积压查询归 T14。TTY 后端只处理设备与字符流。未知请求按对象返回 ENOTTY 或适用错误，不能返回假成功。
2. P、F、W、N、M、C、T 由通用服务的受权子会话实现，不用每个方法再经过一个全局转换服务。X 仅供 Linux 特有操作。信号返回、系统调用重启与成功 exec 会改变继续方式，原始调用方不得额外写入普通返回寄存器。表中空结果只说明没有业务值，不要求返回原用户 PC。
3. 逐号表的 R 不创建一套无效方法。若已有通用服务提供被参考表拒绝的额外行为，Linux 适配层可按其现有受权接口使用，记录增强项与 Linux 差分。若需要新增公开原生方法，必须分配新号并发布相应 IDL 快照。不得静默占用保留号或扩展既有会话授权。
4. 每种合并入口须以同一语义输入比较返回、errno、用户缓冲、偏移、fd 复用、信号和资源清理。对 P1 比较调用方栈上的 Direct Call、Direct Dispatch 同核交接和普通请求。保持同一任务与 PID，核对来源、有效主体恢复和两端 CPU 计费。对嵌套调用核对任务子会话、逐跳来源和逐层返回。下游失配不得增加未定义的 errno 或重做已提交的修改。对 F1、F2 同时测试 Direct Dispatch、Endpoint.Call 命中、普通队列、短完成、部分缺页及取消。对 F3 和 F6 覆盖并发关闭与重复结果。对 F15 逐命令验证参数方向。对 W7 验证比较、登记、重查与唤醒竞争。服务间延迟结果须回原主体结算。
5. 逐项检查方法号不重复、旧号未复用、值长度与 IDL 编码一致、每个源名称只有一个顶层处置目标。实际测试按所选 ISA 执行。本轮不要求为原生 libc、其他 Persona 或多机转发实现额外代码。
