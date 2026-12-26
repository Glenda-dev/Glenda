# Glenda Native Nginx 验收 v1.0

> **已冻结 · 2026-12-26**　首个大型原生 C 应用的源码构建、单机运行、同进程跨节点并发与起源节点撤离。依据[用户态运行库](./USER_RUNTIME_V1.md)、[libc 与 pthread](./LIBC_POSIX_V1.md)、[原生迁移](./NATIVE_MIGRATION_V1.md#L343)、[Portal](./PORTAL_V1.md)和[多机控制面](./CLUSTER_CONTROL_V1.md#L195)。本文只规定验收与证据。当前没有目标编译、HTTP 运行、硬件或迁移通过记录。

## 1　唯一的通过口径

以 [Nginx release-1.30.9](https://github.com/nginx/nginx/tree/release-1.30.9) 为本版源码夹具，原生 musl 1.2.6 适配为 C 环境。运行平台是 Glenda，不加载 Linux Persona。验收对象是普通动态链接的原生应用。不能以静态链接程序、原厂 Alpine 二进制、Linux 目标三元组、宿主代理的 HTTP 服务或系统模块替代。本次“静态 HTTP”指服务静态内容，不改变共享 libc 的要求。

单机功能、原生三节点迁移、原厂 Linux Nginx 兼容是三个独立结果。原厂兼容线继续保留[原多机条件](./CLUSTER_CONTROL_V1.md#L215)。原生跨机测试每轮在同一种 ISA 上进行，四种目标分别报告。允许一种 ISA 先打通开发流程。未在其余 ISA 运行的部分不能计为四架构通过。

## 2　构建输入与适配范围

1. 固定上游源码、原始摘要、批准的补丁、目标和宿主工具版本、实际命令参数、sysroot 摘要、原生接口与迁移构建标识。按目标分别产生 ELF 主程序、原生解释器、动态 libc 和必要依赖。正式交付按 FatELF 核验。单片只作开发试验。普通应用不伪装成 driver 或 service，没有特权模块入口或管理钩子。
2. 允许的改动限定于 Glenda 平台选择、构建探测、目标头与常量、机器辅助入口、系统 I/O 适配和 sendfile 接入。禁止修改 HTTP 业务、任务队列、线程池并发算法或主从模型以绕过缺失功能。保存差异清单并报告仍需的适配。不必把 Nginx 私有线程、FD 或事件结构写进系统 IDL。
3. 配置阶段要区分宿主和目标。[平台选择](https://github.com/nginx/nginx/blob/release-1.30.9/auto/os/conf)、[特性探测](https://github.com/nginx/nginx/blob/release-1.30.9/auto/feature)及[类型尺寸探测](https://github.com/nginx/nginx/blob/release-1.30.9/auto/types/sizeof)必须使用对应目标。可由目标执行器实际运行，或从同一构建的已验证目标记录导入。只知可编译而不知运行结果时不得填成功。不定义虚假的 NGX_LINUX 去调用宿主接口。
4. 首组用无压缩、无业务扩展、无 TLS 加密的 HTTP/1.1 静态文件。可以关闭不需的 rewrite、外部正则和压缩模块，记录实际依赖。必须启用 [--with-threads](https://nginx.org/en/docs/configure.html) 并在实际服务位置使用 [aio threads](https://nginx.org/en/docs/http/ngx_http_core_module.html#aio)。单独启用文件 AIO 或只看到编译选项均不充分。沿用上游 epoll 事件后端，要求真实可用的 eventfd。显式给出线程池规模、worker 数、正文路径、实际发送模式与监听位置。线程化 sendfile 必须由 Glenda 平台适配证明，不能由 Linux 后端的存在推断。
5. 开机先验证 C 与 pthread 的独立用例。再核验实际目标 ELF 的解释器、依赖闭包、入口、栈与 TLS 视图、动态重定位、未解析符号、可迁移点及构建摘要。确认没有 Linux 系统调用翻译前端，没有宿主生成的统计结果混入目标日志。将启动参数、配置、根目录、日志权限、进程凭据及监听资格明确交付。验证目标环境中的版本输出、配置语法和实际加载的配置。

## 3　必须打通的依赖

| Nginx 行为 | Glenda 责任 | 首个失败条件 |
| --- | --- | --- |
| [线程池创建与回送](https://github.com/nginx/nginx/blob/release-1.30.9/src/core/ngx_thread_pool.c) | detached 线程、pthread_sigmask、条件等待、原子完成链、线程安全的通知 | 缺少 ngx_notify、线程创建失败或只有主线程在执行文件任务 |
| [错误检查互斥量](https://github.com/nginx/nginx/blob/release-1.30.9/src/os/unix/ngx_thread_mutex.c) | 跨节点稳定短号、合法锁所有者、低层等待与重排 | 返回假成功、迁移导致错误的 EPERM 或锁遗失 |
| [epoll 后端](https://github.com/nginx/nginx/blob/release-1.30.9/src/event/modules/ngx_epoll_module.c) | W4、W5、W10，Ready.epoll_wait，保留边沿、原 user_data 和通知 | 假定每个线程任务必定产生一条独立 epoll 事件 |
| [创建 worker](https://github.com/nginx/nginx/blob/release-1.30.9/src/os/unix/ngx_process.c) | socketpair、非阻塞、FIOASYNC、F_SETOWN、fork、CoW、共享计数和 waitpid | 只有重建进程才能继续工作，或原 FD 失去关联 |
| [主控循环](https://github.com/nginx/nginx/blob/release-1.30.9/src/os/unix/ngx_process_cycle.c)和[通道](https://github.com/nginx/nginx/blob/release-1.30.9/src/os/unix/ngx_channel.c) | sigaction、掩码、可迁移 sigsuspend、进程通知、通道与原控制消息收尾 | master 留在 A、重复交付信号、丢控制权或将未安装的 FD 当作成功 |
| [时间缓存](https://github.com/nginx/nginx/blob/release-1.30.9/src/core/ngx_times.c)与[定时队列](https://github.com/nginx/nginx/blob/release-1.30.9/src/event/ngx_event_timer.h) | 可迁移的单调时间、时钟域与过期顺序 | 迁移导致时钟倒退、所有连接立即过期或限时重新开始 |
| [文件读取](https://github.com/nginx/nginx/blob/release-1.30.9/src/os/unix/ngx_files.c)与[发送链对照](https://github.com/nginx/nginx/blob/release-1.30.9/src/os/unix/ngx_linux_sendfile_chain.c) | 定位读取、文件对象、socket 背压、真实 F12 传输和部分进度 | 重读、重复发送、数据截断或悄悄改用未声明路径 |

测试覆盖本次构建的实际依赖闭包，包括所得的符号及隐式依赖，例如内存映射、时间、目录、用户和组、文件状态、进程限制、日志、信号及 socket 选项。不得为了通过链接而给必需接口提供固定成功。用于探测非必要功能的明确拒绝须与实际配置一致。

### 需要显式交付的资源与测试记录

给 Nginx 的 C 运行库准备 Images、Threads、Signals、Allocator、PortFactory、已批准的 Unix 会话、等待入口和可迁移的时间域。按实际使用裁剪方法与映射范围。配置默认不允许程序枚举全局环境或继承任意设备。把实际 FD 表、可见路径、进程资源限制、用户与组、日志目的地、文件访问权和监听地址记录到测试清单，不用全权管理员启动所有用例。

必须分别测缺失线程能力、时钟域不相容、无法打开库、eventfd 无法建立、接收额度不足和缺少文件或监听权。记录真实返回和失败位置。开发阶段可用小夹具先验证接口，正式结果必须来自实际目标程序。

**任务关联。** 观测每份线程池任务从应用队列到文件线程、提供者、完成链、通知、事件循环与网络发送的事实。只在确实存在原生 Op 的位置记录 Op，其余用受控日志的逻辑任务序号关联。eventfd 可以合并多笔通知，不能用通知总数充当任务总数。

## 4　一次请求怎样检验整条路径

固定 A、B 为同 ISA 的已核验硬件一致域，C 只提供远程卷、网络入口及 TCP。仿真配置由 A、B 共享进程后备，C 不映射它。三台机器各有自己的系统与受限传输区。测试请求从 C 到达，最初由 A 上的 Nginx 事件循环处理。

1. 在 A 通过受权 Image 创建暂停的原生程序，启动后按用户态约定装载动态依赖，进入 Nginx。确认 master 仍在，worker 数为一。主线程、线程池及父子控制通道使用同一套原生运行库。没有 Linux Persona 或宿主代行的进程、同步或 socket。
2. 让同一个 worker 的文件线程迁往 B，事件循环保留在 A。记录执行实例、逻辑线程、源与目标 Peer 和执行代次。必须观察两端并发进展。预设独立工作线程数不能用多进程替代。
3. 首轮关闭 sendfile。让静态文件命中线程读取，记录任务发布、工作线程醒来、定位读实际前缀、完成通知和响应发送。用多笔请求使读取和事件处理重叠，单列用户锁等待、实际读取与网络传输。定位读不能用来验证共享偏移，另用两个共享打开对象的 FD 做普通顺序读取。
4. 请求进行中撤离 A。核对 master、worker、挂载、等待键、事件源、时间域与授权的实际接收者。停掉 A 来宾和对应代理后仍以同一客户端连接完成原响应并再次发请求。另开新连接检查监听。检查响应长度与内容。禁止重载配置、重启进程、替换 worker、自动重连或改由宿主提供响应。
5. 开 sendfile 另起独立试次并重复上述检查。记录真实传输接口和部分发送事实。只改变配置、实际仍执行普通读取不能算通过。两条路径都须记录测试环境与原始证据。

## 5　逐级通过条件

| 等级 | 必须通过的观察 | 不可替代的后续条件 |
| --- | --- | --- |
| N0 原生启动 | 在目标端启动动态链接 C 夹具，核对参数、标准流、TLS、共享 libc、运行时新库和正常退出 | 单独的 libc 探针不等于 Nginx 通过 |
| N1 线程与进程 | [C 绑定的并发反例](./LIBC_POSIX_V1.md)全部通过，包括多线程 fork 完整继续和安全拒绝 | 只跑单线程 master 无法验证受检扩展 |
| N2 单机 HTTP | 启动目标配置，对已知文件完成完整响应、范围读取、错误路径与 keep-alive。单进程调试只可作中间结果 | 记录实际内容、响应长度与文件版本，禁止预生成响应 |
| N3 单机线程池 | 实际开启 aio threads，观察文件任务在不同逻辑线程执行、eventfd 回送、epoll 唤醒 | 不能由普通请求成功推断线程通路已经生效 |
| N4 完整进程 | master 存活、worker 数固定为 1，线程池显式小规模。先测信号、控制通道、回收与错误退出，再为两个正式试次分别重新启动环境 | 正式试次内禁止通过信号人为重载或另起 worker |
| N5 跨机并发 | A 运行事件循环，B 运行至少一个同 worker 的真实 I/O 线程，C 提供卷与 TCP。两个执行区间有可核对的重叠进度 | 不能用两个 worker、两个实例、一次进程切换或不同虚拟机时钟的裸数字证明 |
| N6 计划撤离 | 按 §4 的关 sendfile 试次真正关 A，B、C 自洽继续 | 既要原长连接完成原请求和后续请求，也要新建连接成功 |
| N7 独立发送试次 | 从干净的三节点配置打开 sendfile 重跑 N5、N6，证明工作线程执行受权传输，验证实际进度与背压 | 退回预读加普通发送不算该试次通过。能用 sendfile 不自动标为零拷贝 |

**并发证据。** 为每轮保留实例与映像代次、逻辑线程、Peer、执行代次、本地执行序列、关联 Op、连接身份、文件范围和任务发生顺序。使用受控的跨节点观测屏障或有误差界的同源跟踪，证明同一个地址空间内的事件循环和文件线程同时有执行机会并且各有进展。单独的时间戳、HTTP 吞吐或跨节点收发字节都不充分。仅 RDMA 没有共同一致后备时可验证整体搬移，不能标记 N5 通过。

**连接证据。** 将外部客户端的重试关闭，记录每次握手和服务端原 socket 对象。旧连接的请求跨过撤离，响应内容和范围连续，且同一连接还能再请求一次。关 A 后清除缓存中的 A 位置提示，新缺页、新线程、旧 FD、旧等待和新连接都必须工作。C 保有 TCP，不要求在此次将 TCP 本体移到 B。与该卷有关的挂载状态、锁、打开对象和对旧写者的阻断仍须由 VFS、ext4 及 storage 分别出具真实证据。缺少提供者实现或状态格式时报告阻塞。

**故障与否决。** 在动态库打开、TLS 准备、信号登记、条件队列移交、FD 回送、epoll 已取未交付、文件前缀已处理及最后一次撤离确认前后分别中断。尝试库版本错误、权限缩小、真实接收者未知、旧号重投、队列打满、主动取消和外部写结果不明。要求无重复执行、无双写、无错误恢复。证据不足时拒绝关机是正确的故障处理，但不能把该次计作成功撤离。

**范围与报告。** 分列提交身份、版本、机型、是否为仿真、CPU 数、线程池大小、文件大小、缓存冷热、并发量、单机、A/B 分布及 A 离线后的吞吐、尾延迟、实际复制字节、等待登记次数、迁移停顿和最长连接空窗。保留同机基准。未执行、被阻塞、语义失败、仿真通过和实机通过分别记录。不得从静态表、目标探测或开发单片断言正式四片已验收。
