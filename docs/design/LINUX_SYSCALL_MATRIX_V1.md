# Glenda Linux 系统调用逐号契约 v1.0

> **已冻结 · 2026-12-25**　单机内核，选定的一个 ISA。冻结的是可复查的目标与验收口径。所有实际执行结果均为未测，不能用本表声称已经兼容。

## 1 依据与裁决顺序

- 逐行核对 [gVisor Sentry 88a10c9fe5aa 的两张 Linux 表](https://github.com/gvisor/gvisor/blob/88a10c9fe5aaa8bb9540d28576fdeaa4ff5e7e06/pkg/sentry/syscalls/linux/linux64.go#L28-L786)以及[支持分类与错误路径](https://github.com/gvisor/gvisor/blob/88a10c9fe5aaa8bb9540d28576fdeaa4ff5e7e06/pkg/sentry/syscalls/syscalls.go#L37-L128)。这是可追溯的对照快照，只约束最低可观察行为，不限制 Glenda 源码如何组织，不要求引入 Sentry 或 runsc。
- 编号和参数按照所选目标 Linux UAPI 核验。[Linux 6.18 x86-64](https://github.com/torvalds/linux/blob/v6.18/arch/x86/entry/syscalls/syscall_64.tbl) 和 [6.18 通用表](https://github.com/torvalds/linux/blob/v6.18/scripts/syscall.tbl)是本轮基础。表内新增的 [470 listns，Linux 6.19](https://github.com/torvalds/linux/blob/v6.19/arch/x86/entry/syscalls/syscall_64.tbl) 与 [471 rseq_slice_yield，Linux 7.0](https://github.com/torvalds/linux/blob/v7.0/arch/x86/entry/syscalls/syscall_64.tbl)按引入版本另测。6.18 对没有的号测 ENOSYS，不假称支持后来的功能。
- 既有通用服务若已提供更完整的 Linux 行为，在当前产品配置、权限与验证满足时复用它。记录与 Sentry 的差异、提供者和相应 Linux 对照，不能重复计成两种结果，也不为追齐 Linux 全部选项另造专用内核实现。不能把基线未实现作为无条件成功的理由。既不能越过宿主授权，也不能将无效参数、无权限、命令不支持和号码不存在混成一种错误。
- [Persona 规范](./PERSONA_LINUX_V1.md)规定入站、访存、信号与恢复，[Unix 协议](./UNIX_PROTOCOL_V1.md)定义目标方法，[Alpine 验收](./ALPINE_ACCEPTANCE_V1.md)独立判定工作负载。不能以 shell 已启动覆盖任一未测行。

## 2 分母与映射规则

| Sentry 参考表 | F 支持 | P 部分支持 | E 固定错误 | E+ 固定错误及事件 | C 权限分支 | 合计 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| AMD64 | 228 | 68 | 17 | 50 | 22 | 385 |
| ARM64 | 193 | 66 | 5 | 45 | 18 | 327 |
| 两表 | 421 | 134 | 22 | 95 | 40 | 712 |

**表的读法。** 按公开调用名并排显示。385 个不同名称中，327 个两表都有，58 个仅 AMD64 有，不能把两个 ISA 的同号当同一方法。x86、Arm 分别指 64 位 AMD64 和 AArch64。RV、LA 是 [RV64](https://github.com/torvalds/linux/blob/v6.18/arch/riscv/kernel/Makefile.syscalls) 和 [LoongArch64](https://github.com/torvalds/linux/blob/v6.18/arch/loongarch/kernel/Makefile.syscalls) 基于 Linux 通用表的移植对照，不是 Sentry 原生表。按目标的 common、64 和各架构附加组过滤，排除 32 位兼容组及 x32。表中横线为该 ABI 未分配此名字，不是允许填一个同号别名。RV、LA 列含两项较新版本。实际编译以目标 UAPI 和内核配置复核。

**逐号判据。** F 合并 Supported 与 SupportedPoint，P 合并两种 PartiallySupported。Point 表示附加观测入口，不新增调用号。F 至少验证成功、错误、可观察副作用与并发边界。P 核对表列能力、拒绝或忽略条件及至少一个边界反例，不能只测名称存在。表内摘要与处理器实现不一致时，按同一提交实际执行路径校验并记录配置。实际有开关的调用要分别测试启用和禁用，不能靠关闭全部功能获得通过。

**R 拒绝或已有能力复用。** 未有等价通用能力时，E/ 后为准确 errno，E+ 后为 errno 并发出一次受控的未实现事件。C/ 后为所检查的 Linux 能力，按照 Sentry 的 HasRootCapability 语义，在当前 Linux 实例的根用户命名空间核对。缺权返回 EPERM，有权仍未提供时记录事件并返回 ENOSYS。该能力不表示 Glenda 内核授权。kexec_file_load 的两项以 x86、Arm 顺序列出。RV 和 LA 如有同名冲突，不照抄其他架构的权限判定，按本地 UAPI 单列。已有服务提供的增强项须另有用例和授权，原 R 行不删除。

**空洞与特殊入口。** AMD64 显式范围为 0–336、424–471，ARM64 为 0–243、260–294、424–471。无对应入口走缺失分支，返回 ENOSYS 并按基线记事件。禁止对稀疏号按最大号分配巨型表。AMD64 的三个旧 vsyscall 地址分别映射 gettimeofday、time、getcpu，单列入口测试，不增加分母。RV64 的 258 riscv_hwprobe 与 259 riscv_flush_icache 属于架构附加项，按所选 Linux 支持和实际安全机制另验，不能计入 Sentry 的 712 项。

**进度记录。** 每个实际目标以架构、号码、参照版本和测试配置为键，跟踪未实现、已路由、已实现待测、基线通过、增强通过、正确拒绝、受阻或失败。每次保存 Linux 版本与配置、Glenda 版本、用例、输入类别、返回与 errno、用户内存变化、信号或资源副作用和清理结论。目标之外写不适用，不得计为通过。完整覆盖声明必须给出精确分母与各状态数量。表中 296 个名字有方法或扩展路径，89 个名字走 R 规则。

## 3 逐号索引

按 AMD64 区间排版，其他架构从同一行取各自的号。P 后接数字是 Process 方法引用，Sentry 一栏的单独 P 才表示部分支持。所有方法号独立于 Linux 号码，T 类终端操作从 ioctl 路由。

### 0–49

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `read` | 0 | 63 | 63 | 63 | F | F1 | 按方法及 ABI 差分 | 未测 |
| `write` | 1 | 64 | 64 | 64 | F | F2 | 按方法及 ABI 差分 | 未测 |
| `open` | 2 | — | — | — | F | F3 | 按方法及 ABI 差分 | 未测 |
| `close` | 3 | 57 | 57 | 57 | F | F4 | 按方法及 ABI 差分 | 未测 |
| `stat` | 4 | — | — | — | F | F23 | 按方法及 ABI 差分 | 未测 |
| `fstat` | 5 | 80 | 80 | 80 | F | F23 | 按方法及 ABI 差分 | 未测 |
| `lstat` | 6 | — | — | — | F | F23 | 按方法及 ABI 差分 | 未测 |
| `poll` | 7 | — | — | — | F | W2 | 按方法及 ABI 差分 | 未测 |
| `lseek` | 8 | 62 | 62 | 62 | F | F8 | 按方法及 ABI 差分 | 未测 |
| `mmap` | 9 | 222 | 222 | 222 | F | M1 | 按方法及 ABI 差分 | 未测 |
| `mprotect` | 10 | 226 | 226 | 226 | F | M2 | 按方法及 ABI 差分 | 未测 |
| `munmap` | 11 | 215 | 215 | 215 | F | M3 | 按方法及 ABI 差分 | 未测 |
| `brk` | 12 | 214 | 214 | 214 | F | M4 | 按方法及 ABI 差分 | 未测 |
| `rt_sigaction` | 13 | 134 | 134 | 134 | F | P32 | 按方法及 ABI 差分 | 未测 |
| `rt_sigprocmask` | 14 | 135 | 135 | 135 | F | P33 | 按方法及 ABI 差分 | 未测 |
| `rt_sigreturn` | 15 | 139 | 139 | 139 | F | X1 | 按方法及 ABI 差分 | 未测 |
| `ioctl` | 16 | 29 | 29 | 29 | F | F15 | F15 再分派 T1–T14、网络和设备控制。按命令验收 | 未测 |
| `pread64` | 17 | 67 | 67 | 67 | F | F9 | 按方法及 ABI 差分 | 未测 |
| `pwrite64` | 18 | 68 | 68 | 68 | F | F10 | 按方法及 ABI 差分 | 未测 |
| `readv` | 19 | 65 | 65 | 65 | F | F11 | 按方法及 ABI 差分 | 未测 |
| `writev` | 20 | 66 | 66 | 66 | F | F11 | 按方法及 ABI 差分 | 未测 |
| `access` | 21 | — | — | — | F | F25 | 按方法及 ABI 差分 | 未测 |
| `pipe` | 22 | — | — | — | F | W1 | 按方法及 ABI 差分 | 未测 |
| `select` | 23 | — | — | — | F | W3 | 按方法及 ABI 差分 | 未测 |
| `sched_yield` | 24 | 124 | 124 | 124 | F | P22 | 按方法及 ABI 差分 | 未测 |
| `mremap` | 25 | 216 | 216 | 216 | F | M5 | 按方法及 ABI 差分 | 未测 |
| `msync` | 26 | 227 | 227 | 227 | P | M6 | 不承诺完整介质落盘。若复用 ext4 明确持久化能力，另验崩溃结果 | 未测 |
| `mincore` | 27 | 232 | 232 | 232 | P | M7 | 已映射页的占位驻留结果，测空洞错误 | 未测 |
| `madvise` | 28 | 233 | 233 | 233 | P | M8 | 至少 DONTNEED、DONTFORK，其他按处理器实际分支核验，区分忽略与拒绝 | 未测 |
| `shmget` | 29 | 194 | 194 | 194 | P | W15 | 不要求 SHM_HUGETLB | 未测 |
| `shmat` | 30 | 196 | 196 | 196 | P | W16 | 不要求 SHM_RND | 未测 |
| `shmctl` | 31 | 195 | 195 | 195 | P | W18 | 不要求 SHM_LOCK 和 SHM_UNLOCK | 未测 |
| `dup` | 32 | 23 | 23 | 23 | F | F6 | 按方法及 ABI 差分 | 未测 |
| `dup2` | 33 | — | — | — | F | F6 | 按方法及 ABI 差分 | 未测 |
| `pause` | 34 | — | — | — | F | P36 | 按方法及 ABI 差分 | 未测 |
| `nanosleep` | 35 | 101 | 101 | 101 | F | C3 | 按方法及 ABI 差分 | 未测 |
| `getitimer` | 36 | 102 | 102 | 102 | F | C4 | 按方法及 ABI 差分 | 未测 |
| `alarm` | 37 | — | — | — | F | C5 | 按方法及 ABI 差分 | 未测 |
| `setitimer` | 38 | 103 | 103 | 103 | F | C4 | 按方法及 ABI 差分 | 未测 |
| `getpid` | 39 | 172 | 172 | 172 | F | P1 | 按方法及 ABI 差分 | 未测 |
| `sendfile` | 40 | 71 | 71 | 71 | F | F12 | 按方法及 ABI 差分 | 未测 |
| `socket` | 41 | 198 | 198 | 198 | F | N1 | 按方法及 ABI 差分 | 未测 |
| `connect` | 42 | 203 | 203 | 203 | F | N4 | 按方法及 ABI 差分 | 未测 |
| `accept` | 43 | 202 | 202 | 202 | F | N6 | 按方法及 ABI 差分 | 未测 |
| `sendto` | 44 | 206 | 206 | 206 | F | N9 | 按方法及 ABI 差分 | 未测 |
| `recvfrom` | 45 | 207 | 207 | 207 | F | N10 | 按方法及 ABI 差分 | 未测 |
| `sendmsg` | 46 | 211 | 211 | 211 | F | N11 | 按方法及 ABI 差分 | 未测 |
| `recvmsg` | 47 | 212 | 212 | 212 | F | N11 | 按方法及 ABI 差分 | 未测 |
| `shutdown` | 48 | 210 | 210 | 210 | F | N13 | 按方法及 ABI 差分 | 未测 |
| `bind` | 49 | 200 | 200 | 200 | F | N3 | 按方法及 ABI 差分 | 未测 |


### 50–99

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `listen` | 50 | 201 | 201 | 201 | F | N5 | 按方法及 ABI 差分 | 未测 |
| `getsockname` | 51 | 204 | 204 | 204 | F | N7 | 按方法及 ABI 差分 | 未测 |
| `getpeername` | 52 | 205 | 205 | 205 | F | N7 | 按方法及 ABI 差分 | 未测 |
| `socketpair` | 53 | 199 | 199 | 199 | F | N2 | 按方法及 ABI 差分 | 未测 |
| `setsockopt` | 54 | 208 | 208 | 208 | F | N8 | 按方法及 ABI 差分 | 未测 |
| `getsockopt` | 55 | 209 | 209 | 209 | F | N8 | 按方法及 ABI 差分 | 未测 |
| `clone` | 56 | 220 | 220 | 220 | P | P3 | 不要求 CLONE_NEWTIME 和 CLONE_SYSVSEM，按架构核对 TLS 与 child_tid 顺序 | 未测 |
| `fork` | 57 | — | — | — | F | P2 | 按方法及 ABI 差分 | 未测 |
| `vfork` | 58 | — | — | — | F | P2 | 按方法及 ABI 差分 | 未测 |
| `execve` | 59 | 221 | 221 | 221 | F | P4 | 按方法及 ABI 差分 | 未测 |
| `exit` | 60 | 93 | 93 | 93 | F | P5 | 按方法及 ABI 差分 | 未测 |
| `wait4` | 61 | 260 | 260 | 260 | F | P6 | 按方法及 ABI 差分 | 未测 |
| `kill` | 62 | 129 | 129 | 129 | F | P31 | 按方法及 ABI 差分 | 未测 |
| `uname` | 63 | 160 | 160 | 160 | F | P44 | 按方法及 ABI 差分 | 未测 |
| `semget` | 64 | 190 | 190 | 190 | F | W19 | 按方法及 ABI 差分 | 未测 |
| `semop` | 65 | 193 | 193 | 193 | P | W20 | 不要求 SEM_UNDO | 未测 |
| `semctl` | 66 | 191 | 191 | 191 | F | W21 | 按方法及 ABI 差分 | 未测 |
| `shmdt` | 67 | 197 | 197 | 197 | F | W17 | 按方法及 ABI 差分 | 未测 |
| `msgget` | 68 | 186 | 186 | 186 | F | W22 | 按方法及 ABI 差分 | 未测 |
| `msgsnd` | 69 | 189 | 189 | 189 | F | W23 | 按方法及 ABI 差分 | 未测 |
| `msgrcv` | 70 | 188 | 188 | 188 | F | W24 | 按方法及 ABI 差分 | 未测 |
| `msgctl` | 71 | 187 | 187 | 187 | F | W25 | 按方法及 ABI 差分 | 未测 |
| `fcntl` | 72 | 25 | 25 | 25 | F | F14 | 按方法及 ABI 差分 | 未测 |
| `flock` | 73 | 32 | 32 | 32 | F | F16 | 按方法及 ABI 差分 | 未测 |
| `fsync` | 74 | 82 | 82 | 82 | F | F17 | 按方法及 ABI 差分 | 未测 |
| `fdatasync` | 75 | 83 | 83 | 83 | F | F17 | 按方法及 ABI 差分 | 未测 |
| `truncate` | 76 | 45 | 45 | 45 | F | F20 | 按方法及 ABI 差分 | 未测 |
| `ftruncate` | 77 | 46 | 46 | 46 | F | F20 | 按方法及 ABI 差分 | 未测 |
| `getdents` | 78 | — | — | — | F | F26 | 按方法及 ABI 差分 | 未测 |
| `getcwd` | 79 | 17 | 17 | 17 | F | F27 | 按方法及 ABI 差分 | 未测 |
| `chdir` | 80 | 49 | 49 | 49 | F | F28 | 按方法及 ABI 差分 | 未测 |
| `fchdir` | 81 | 50 | 50 | 50 | F | F28 | 按方法及 ABI 差分 | 未测 |
| `rename` | 82 | — | — | — | F | F33 | 按方法及 ABI 差分 | 未测 |
| `mkdir` | 83 | — | — | — | F | F30 | 按方法及 ABI 差分 | 未测 |
| `rmdir` | 84 | — | — | — | F | F32 | 按方法及 ABI 差分 | 未测 |
| `creat` | 85 | — | — | — | F | F3 | 按方法及 ABI 差分 | 未测 |
| `link` | 86 | — | — | — | F | F34 | 按方法及 ABI 差分 | 未测 |
| `unlink` | 87 | — | — | — | F | F32 | 按方法及 ABI 差分 | 未测 |
| `symlink` | 88 | — | — | — | F | F35 | 按方法及 ABI 差分 | 未测 |
| `readlink` | 89 | — | — | — | F | F36 | 按方法及 ABI 差分 | 未测 |
| `chmod` | 90 | — | — | — | F | F37 | 按方法及 ABI 差分 | 未测 |
| `fchmod` | 91 | 52 | 52 | 52 | F | F37 | 按方法及 ABI 差分 | 未测 |
| `chown` | 92 | — | — | — | F | F38 | 按方法及 ABI 差分 | 未测 |
| `fchown` | 93 | 55 | 55 | 55 | F | F38 | 按方法及 ABI 差分 | 未测 |
| `lchown` | 94 | — | — | — | F | F38 | 按方法及 ABI 差分 | 未测 |
| `umask` | 95 | 166 | 166 | 166 | F | F39 | 按方法及 ABI 差分 | 未测 |
| `gettimeofday` | 96 | 169 | 169 | 169 | F | C1 | 按方法及 ABI 差分 | 未测 |
| `getrlimit` | 97 | 163 | 163 | — | F | P17 | 按方法及 ABI 差分 | 未测 |
| `getrusage` | 98 | 165 | 165 | 165 | P | P18 | 核对 CPU 时间粒度，RSS、缺页和块计数按基线允许缺项 | 未测 |
| `sysinfo` | 99 | 179 | 179 | 179 | P | P46 | 核对内存与运行时长，负载、共享、缓冲、交换和高端内存字段按基线 | 未测 |


### 100–149

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `times` | 100 | 153 | 153 | 153 | F | P19 | 按方法及 ABI 差分 | 未测 |
| `ptrace` | 101 | 117 | 117 | 117 | P | P42 | 不要求 PEEKSIGINFO、SECCOMP_GET_FILTER，限制同环境可追踪关系 | 未测 |
| `getuid` | 102 | 174 | 174 | 174 | F | P11 | 按方法及 ABI 差分 | 未测 |
| `syslog` | 103 | 116 | 116 | 116 | P | X2 | 仅环境内可见的兼容输出，不传出宿主日志 | 未测 |
| `getgid` | 104 | 176 | 176 | 176 | F | P11 | 按方法及 ABI 差分 | 未测 |
| `setuid` | 105 | 146 | 146 | 146 | F | P13 | 按方法及 ABI 差分 | 未测 |
| `setgid` | 106 | 144 | 144 | 144 | F | P13 | 按方法及 ABI 差分 | 未测 |
| `geteuid` | 107 | 175 | 175 | 175 | F | P11 | 按方法及 ABI 差分 | 未测 |
| `getegid` | 108 | 177 | 177 | 177 | F | P11 | 按方法及 ABI 差分 | 未测 |
| `setpgid` | 109 | 154 | 154 | 154 | F | P8 | 按方法及 ABI 差分 | 未测 |
| `getppid` | 110 | 173 | 173 | 173 | F | P1 | 按方法及 ABI 差分 | 未测 |
| `getpgrp` | 111 | — | — | — | F | P1 | 按方法及 ABI 差分 | 未测 |
| `setsid` | 112 | 157 | 157 | 157 | F | P10 | 按方法及 ABI 差分 | 未测 |
| `setreuid` | 113 | 145 | 145 | 145 | F | P13 | 按方法及 ABI 差分 | 未测 |
| `setregid` | 114 | 143 | 143 | 143 | F | P13 | 按方法及 ABI 差分 | 未测 |
| `getgroups` | 115 | 158 | 158 | 158 | F | P15 | 按方法及 ABI 差分 | 未测 |
| `setgroups` | 116 | 159 | 159 | 159 | F | P15 | 按方法及 ABI 差分 | 未测 |
| `setresuid` | 117 | 147 | 147 | 147 | F | P13 | 按方法及 ABI 差分 | 未测 |
| `getresuid` | 118 | 148 | 148 | 148 | F | P12 | 按方法及 ABI 差分 | 未测 |
| `setresgid` | 119 | 149 | 149 | 149 | F | P13 | 按方法及 ABI 差分 | 未测 |
| `getresgid` | 120 | 150 | 150 | 150 | F | P12 | 按方法及 ABI 差分 | 未测 |
| `getpgid` | 121 | 155 | 155 | 155 | F | P7 | 按方法及 ABI 差分 | 未测 |
| `setfsuid` | 122 | 151 | 151 | 151 | F | P14 | 按方法及 ABI 差分 | 未测 |
| `setfsgid` | 123 | 152 | 152 | 152 | F | P14 | 按方法及 ABI 差分 | 未测 |
| `getsid` | 124 | 156 | 156 | 156 | F | P9 | 按方法及 ABI 差分 | 未测 |
| `capget` | 125 | 90 | 90 | 90 | F | P16 | 按方法及 ABI 差分 | 未测 |
| `capset` | 126 | 91 | 91 | 91 | F | P16 | 按方法及 ABI 差分 | 未测 |
| `rt_sigpending` | 127 | 136 | 136 | 136 | F | P34 | 按方法及 ABI 差分 | 未测 |
| `rt_sigtimedwait` | 128 | 137 | 137 | 137 | F | P35 | 按方法及 ABI 差分 | 未测 |
| `rt_sigqueueinfo` | 129 | 138 | 138 | 138 | F | P31 | 按方法及 ABI 差分 | 未测 |
| `rt_sigsuspend` | 130 | 133 | 133 | 133 | F | P36 | 按方法及 ABI 差分 | 未测 |
| `sigaltstack` | 131 | 132 | 132 | 132 | F | P37 | 按方法及 ABI 差分 | 未测 |
| `utime` | 132 | — | — | — | F | F40 | 按方法及 ABI 差分 | 未测 |
| `mknod` | 133 | — | — | — | F | F31 | 按方法及 ABI 差分 | 未测 |
| `uselib` | 134 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `personality` | 135 | 92 | 92 | 92 | P | P40 | 仅查询和无实际影响的标志 | 未测 |
| `ustat` | 136 | — | — | — | E+ENOSYS | R | 按 R 规则 | 未测 |
| `statfs` | 137 | 43 | 43 | 43 | F | F24 | 按方法及 ABI 差分 | 未测 |
| `fstatfs` | 138 | 44 | 44 | 44 | F | F24 | 按方法及 ABI 差分 | 未测 |
| `sysfs` | 139 | — | — | — | E+ENOSYS | R | 按 R 规则 | 未测 |
| `getpriority` | 140 | 141 | 141 | 141 | P | P20 | 核对范围、目标不存在、权限及兼容返回，不宣称改变底层调度 | 未测 |
| `setpriority` | 141 | 140 | 140 | 140 | P | P21 | 核对范围、目标不存在、权限及兼容返回，不宣称改变底层调度 | 未测 |
| `sched_setparam` | 142 | 118 | 118 | 118 | C/CAP_SYS_NICE | R | 按 R 规则 | 未测 |
| `sched_getparam` | 143 | 121 | 121 | 121 | P | P24 | 核对目标和策略、参数、优先级边界及 errno，兼容值不保证实时调度 | 未测 |
| `sched_setscheduler` | 144 | 119 | 119 | 119 | P | P25 | 核对目标和策略、参数、优先级边界及 errno，兼容值不保证实时调度 | 未测 |
| `sched_getscheduler` | 145 | 120 | 120 | 120 | P | P23 | 核对目标和策略、参数、优先级边界及 errno，兼容值不保证实时调度 | 未测 |
| `sched_get_priority_max` | 146 | 125 | 125 | 125 | P | P26 | 核对目标和策略、参数、优先级边界及 errno，兼容值不保证实时调度 | 未测 |
| `sched_get_priority_min` | 147 | 126 | 126 | 126 | P | P26 | 核对目标和策略、参数、优先级边界及 errno，兼容值不保证实时调度 | 未测 |
| `sched_rr_get_interval` | 148 | 127 | 127 | 127 | E+EPERM | R | 按 R 规则 | 未测 |
| `mlock` | 149 | 228 | 228 | 228 | P | M9 | 按基线核对校验、拒绝或弱化结果，不宣称取得硬件锁页权 | 未测 |


### 150–199

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `munlock` | 150 | 229 | 229 | 229 | P | M9 | 按基线核对校验、拒绝或弱化结果，不宣称取得硬件锁页权 | 未测 |
| `mlockall` | 151 | 230 | 230 | 230 | P | M9 | 按基线核对校验、拒绝或弱化结果，不宣称取得硬件锁页权 | 未测 |
| `munlockall` | 152 | 231 | 231 | 231 | P | M9 | 按基线核对校验、拒绝或弱化结果，不宣称取得硬件锁页权 | 未测 |
| `vhangup` | 153 | 58 | 58 | 58 | C/CAP_SYS_TTY_CONFIG | R | 按 R 规则 | 未测 |
| `modify_ldt` | 154 | — | — | — | E/EPERM | R | 按 R 规则 | 未测 |
| `pivot_root` | 155 | 41 | 41 | 41 | F | F44 | 按方法及 ABI 差分 | 未测 |
| `_sysctl` | 156 | — | — | — | E/EPERM | R | 按 R 规则。核对未接线项 | 未测 |
| `prctl` | 157 | 167 | 167 | 167 | P | P41 | 逐项核对进程名、父死信号、子收割者、no_new_privs、seccomp 和能力选项。其余按冻结处理器分支 | 未测 |
| `arch_prctl` | 158 | — | — | — | F | X3 | 按方法及 ABI 差分 | 未测 |
| `adjtimex` | 159 | 171 | 171 | 171 | C/CAP_SYS_TIME | R | 按 R 规则 | 未测 |
| `setrlimit` | 160 | 164 | 164 | — | P | P17 | 逐资源核对限值、越界、读回及实际执行范围，不能放大分区配额 | 未测 |
| `chroot` | 161 | 51 | 51 | 51 | F | F29 | 按方法及 ABI 差分 | 未测 |
| `sync` | 162 | 81 | 81 | 81 | F | F18 | 按方法及 ABI 差分 | 未测 |
| `acct` | 163 | 89 | 89 | 89 | C/CAP_SYS_PACCT | R | 按 R 规则 | 未测 |
| `settimeofday` | 164 | 170 | 170 | 170 | C/CAP_SYS_TIME | R | 按 R 规则 | 未测 |
| `mount` | 165 | 40 | 40 | 40 | F | F42 | 按方法及 ABI 差分 | 未测 |
| `umount2` | 166 | 39 | 39 | 39 | F | F43 | 按方法及 ABI 差分 | 未测 |
| `swapon` | 167 | 224 | 224 | 224 | C/CAP_SYS_ADMIN | R | 按 R 规则 | 未测 |
| `swapoff` | 168 | 225 | 225 | 225 | C/CAP_SYS_ADMIN | R | 按 R 规则 | 未测 |
| `reboot` | 169 | 142 | 142 | 142 | C/CAP_SYS_BOOT | R | 按 R 规则 | 未测 |
| `sethostname` | 170 | 161 | 161 | 161 | F | P45 | 按方法及 ABI 差分 | 未测 |
| `setdomainname` | 171 | 162 | 162 | 162 | F | P45 | 按方法及 ABI 差分 | 未测 |
| `iopl` | 172 | — | — | — | C/CAP_SYS_RAWIO | R | 按 R 规则 | 未测 |
| `ioperm` | 173 | — | — | — | C/CAP_SYS_RAWIO | R | 按 R 规则 | 未测 |
| `create_module` | 174 | — | — | — | C/CAP_SYS_MODULE | R | 按 R 规则。核对未接线项 | 未测 |
| `init_module` | 175 | 105 | 105 | 105 | C/CAP_SYS_MODULE | R | 按 R 规则 | 未测 |
| `delete_module` | 176 | 106 | 106 | 106 | C/CAP_SYS_MODULE | R | 按 R 规则 | 未测 |
| `get_kernel_syms` | 177 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `query_module` | 178 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `quotactl` | 179 | 60 | 60 | 60 | C/CAP_SYS_ADMIN | R | 按 R 规则 | 未测 |
| `nfsservctl` | 180 | 42 | 42 | 42 | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `getpmsg` | 181 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `putpmsg` | 182 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `afs_syscall` | 183 | — | — | — | P | X4 | 仅核对默认 ENOSYS，禁止接入上游测试触发器。核对未接线项 | 未测 |
| `tuxcall` | 184 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `security` | 185 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `gettid` | 186 | 178 | 178 | 178 | F | P1 | 按方法及 ABI 差分 | 未测 |
| `readahead` | 187 | 213 | 213 | 213 | F | F22 | 按方法及 ABI 差分 | 未测 |
| `setxattr` | 188 | 5 | 5 | 5 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `lsetxattr` | 189 | 6 | 6 | 6 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `fsetxattr` | 190 | 7 | 7 | 7 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `getxattr` | 191 | 8 | 8 | 8 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `lgetxattr` | 192 | 9 | 9 | 9 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `fgetxattr` | 193 | 10 | 10 | 10 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `listxattr` | 194 | 11 | 11 | 11 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `llistxattr` | 195 | 12 | 12 | 12 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `flistxattr` | 196 | 13 | 13 | 13 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `removexattr` | 197 | 14 | 14 | 14 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `lremovexattr` | 198 | 15 | 15 | 15 | F | F41 | 按方法及 ABI 差分 | 未测 |
| `fremovexattr` | 199 | 16 | 16 | 16 | F | F41 | 按方法及 ABI 差分 | 未测 |


### 200–249

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `tkill` | 200 | 130 | 130 | 130 | F | P31 | 按方法及 ABI 差分 | 未测 |
| `time` | 201 | — | — | — | F | C1 | 按方法及 ABI 差分 | 未测 |
| `futex` | 202 | 98 | 98 | 98 | P | W7 | 按命令逐项，健壮所有者退出不计作基线已支持，区分注册表接口 | 未测 |
| `sched_setaffinity` | 203 | 122 | 122 | 122 | P | P28 | 按可见 CPU 集与长度核对兼容行为，不承诺物理绑核 | 未测 |
| `sched_getaffinity` | 204 | 123 | 123 | 123 | P | P28 | 按可见 CPU 集与长度核对兼容行为，不承诺物理绑核 | 未测 |
| `set_thread_area` | 205 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `io_setup` | 206 | 0 | 0 | 0 | P | W28 | 核对上下文、受理计数、取消、事件与失败，不要求用户环优化 | 未测 |
| `io_destroy` | 207 | 1 | 1 | 1 | P | W29 | 核对上下文、受理计数、取消、事件与失败，不要求用户环优化 | 未测 |
| `io_getevents` | 208 | 4 | 4 | 4 | P | W30 | 核对上下文、受理计数、取消、事件与失败，不要求用户环优化 | 未测 |
| `io_submit` | 209 | 2 | 2 | 2 | P | W31 | 核对上下文、受理计数、取消、事件与失败，不要求用户环优化 | 未测 |
| `io_cancel` | 210 | 3 | 3 | 3 | P | W32 | 核对上下文、受理计数、取消、事件与失败，不要求用户环优化 | 未测 |
| `get_thread_area` | 211 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `lookup_dcookie` | 212 | 18 | 18 | 18 | C/CAP_SYS_ADMIN | R | 按 R 规则。核对未接线项 | 未测 |
| `epoll_create` | 213 | — | — | — | F | W4 | 按方法及 ABI 差分 | 未测 |
| `epoll_ctl_old` | 214 | — | — | — | E+ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `epoll_wait_old` | 215 | — | — | — | E+ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `remap_file_pages` | 216 | 234 | 234 | 234 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `getdents64` | 217 | 61 | 61 | 61 | F | F26 | 按方法及 ABI 差分 | 未测 |
| `set_tid_address` | 218 | 96 | 96 | 96 | F | P38 | 按方法及 ABI 差分 | 未测 |
| `restart_syscall` | 219 | 128 | 128 | 128 | F | X5 | 按方法及 ABI 差分 | 未测 |
| `semtimedop` | 220 | 192 | 192 | 192 | F | W20 | 按方法及 ABI 差分 | 未测 |
| `fadvise64` | 221 | 223 | 223 | 223 | P | F22 | 按参数和实际处理器复核，提示可无效果。两张表的说明粒度不同 | 未测 |
| `timer_create` | 222 | 107 | 107 | 107 | F | C6 | 按方法及 ABI 差分 | 未测 |
| `timer_settime` | 223 | 110 | 110 | 110 | F | C7 | 按方法及 ABI 差分 | 未测 |
| `timer_gettime` | 224 | 108 | 108 | 108 | F | C8 | 按方法及 ABI 差分 | 未测 |
| `timer_getoverrun` | 225 | 109 | 109 | 109 | F | C9 | 按方法及 ABI 差分 | 未测 |
| `timer_delete` | 226 | 111 | 111 | 111 | F | C10 | 按方法及 ABI 差分 | 未测 |
| `clock_settime` | 227 | 112 | 112 | 112 | F | C2 | 按方法及 ABI 差分 | 未测 |
| `clock_gettime` | 228 | 113 | 113 | 113 | F | C1 | 按方法及 ABI 差分 | 未测 |
| `clock_getres` | 229 | 114 | 114 | 114 | F | C1 | 按方法及 ABI 差分 | 未测 |
| `clock_nanosleep` | 230 | 115 | 115 | 115 | F | C3 | 按方法及 ABI 差分 | 未测 |
| `exit_group` | 231 | 94 | 94 | 94 | F | P5 | 按方法及 ABI 差分 | 未测 |
| `epoll_wait` | 232 | — | — | — | F | W6 | 按方法及 ABI 差分 | 未测 |
| `epoll_ctl` | 233 | 21 | 21 | 21 | F | W5 | 按方法及 ABI 差分 | 未测 |
| `tgkill` | 234 | 131 | 131 | 131 | F | P31 | 按方法及 ABI 差分 | 未测 |
| `utimes` | 235 | — | — | — | F | F40 | 按方法及 ABI 差分 | 未测 |
| `vserver` | 236 | — | — | — | E/ENOSYS | R | 按 R 规则。核对未接线项 | 未测 |
| `mbind` | 237 | 235 | 235 | 235 | P | M10 | 单 NUMA 节点可见，检查参数及查询结果 | 未测 |
| `set_mempolicy` | 238 | 237 | 237 | 237 | P | M10 | 最小策略集，核对合法输入与拒绝分支 | 未测 |
| `get_mempolicy` | 239 | 236 | 236 | 236 | P | M10 | 最小策略集，核对合法输入与拒绝分支 | 未测 |
| `mq_open` | 240 | 180 | 180 | 180 | F | W26 | 按方法及 ABI 差分 | 未测 |
| `mq_unlink` | 241 | 181 | 181 | 181 | F | W27 | 按方法及 ABI 差分 | 未测 |
| `mq_timedsend` | 242 | 182 | 182 | 182 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `mq_timedreceive` | 243 | 183 | 183 | 183 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `mq_notify` | 244 | 184 | 184 | 184 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `mq_getsetattr` | 245 | 185 | 185 | 185 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `kexec_load` | 246 | 104 | 104 | 104 | C/CAP_SYS_BOOT | R | 按 R 规则 | 未测 |
| `waitid` | 247 | 95 | 95 | 95 | F | P6 | 按方法及 ABI 差分 | 未测 |
| `add_key` | 248 | 217 | 217 | 217 | E/EACCES | R | 按 R 规则 | 未测 |
| `request_key` | 249 | 218 | 218 | 218 | E/EACCES | R | 按 R 规则 | 未测 |


### 250–299

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `keyctl` | 250 | 219 | 219 | 219 | P | X6 | 会话空密钥环范围 | 未测 |
| `ioprio_set` | 251 | 30 | 30 | 30 | P | P30 | 核对权限、参数与兼容返回，不宣称实施主机 I/O 调度 | 未测 |
| `ioprio_get` | 252 | 31 | 31 | 31 | P | P30 | 核对权限、参数与兼容返回，不宣称实施主机 I/O 调度 | 未测 |
| `inotify_init` | 253 | — | — | — | P | W12 | 只通知本环境可见事件 | 未测 |
| `inotify_add_watch` | 254 | 27 | 27 | 27 | P | W13 | 只通知本环境可见事件 | 未测 |
| `inotify_rm_watch` | 255 | 28 | 28 | 28 | P | W14 | 只通知本环境可见事件 | 未测 |
| `migrate_pages` | 256 | 238 | 238 | 238 | C/CAP_SYS_NICE | R | 按 R 规则 | 未测 |
| `openat` | 257 | 56 | 56 | 56 | F | F3 | 按方法及 ABI 差分 | 未测 |
| `mkdirat` | 258 | 34 | 34 | 34 | F | F30 | 按方法及 ABI 差分 | 未测 |
| `mknodat` | 259 | 33 | 33 | 33 | F | F31 | 按方法及 ABI 差分 | 未测 |
| `fchownat` | 260 | 54 | 54 | 54 | F | F38 | 按方法及 ABI 差分 | 未测 |
| `futimesat` | 261 | — | — | — | F | F40 | 按方法及 ABI 差分 | 未测 |
| `newfstatat` | 262 | 79 | 79 | 79 | F | F23 | 按方法及 ABI 差分 | 未测 |
| `unlinkat` | 263 | 35 | 35 | 35 | F | F32 | 按方法及 ABI 差分 | 未测 |
| `renameat` | 264 | 38 | — | — | F | F33 | 按方法及 ABI 差分 | 未测 |
| `linkat` | 265 | 37 | 37 | 37 | F | F34 | 按方法及 ABI 差分 | 未测 |
| `symlinkat` | 266 | 36 | 36 | 36 | F | F35 | 按方法及 ABI 差分 | 未测 |
| `readlinkat` | 267 | 78 | 78 | 78 | F | F36 | 按方法及 ABI 差分 | 未测 |
| `fchmodat` | 268 | 53 | 53 | 53 | F | F37 | 按方法及 ABI 差分 | 未测 |
| `faccessat` | 269 | 48 | 48 | 48 | F | F25 | 按方法及 ABI 差分 | 未测 |
| `pselect6` | 270 | 72 | 72 | 72 | F | W3 | 按方法及 ABI 差分 | 未测 |
| `ppoll` | 271 | 73 | 73 | 73 | F | W2 | 按方法及 ABI 差分 | 未测 |
| `unshare` | 272 | 97 | 97 | 97 | P | P43 | 不要求 time 与 cgroup namespace，新视图仍受授权上限约束 | 未测 |
| `set_robust_list` | 273 | 99 | 99 | 99 | F | W8 | 按方法及 ABI 差分 | 未测 |
| `get_robust_list` | 274 | 100 | 100 | 100 | F | W9 | 按方法及 ABI 差分 | 未测 |
| `splice` | 275 | 76 | 76 | 76 | F | F12 | 按方法及 ABI 差分 | 未测 |
| `tee` | 276 | 77 | 77 | 77 | F | F12 | 按方法及 ABI 差分 | 未测 |
| `sync_file_range` | 277 | 84 | 84 | 84 | F | F19 | 按方法及 ABI 差分 | 未测 |
| `vmsplice` | 278 | 75 | 75 | 75 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `move_pages` | 279 | 239 | 239 | 239 | C/CAP_SYS_NICE | R | 按 R 规则 | 未测 |
| `utimensat` | 280 | 88 | 88 | 88 | F | F40 | 按方法及 ABI 差分 | 未测 |
| `epoll_pwait` | 281 | 22 | 22 | 22 | F | W6 | 按方法及 ABI 差分 | 未测 |
| `signalfd` | 282 | — | — | — | F | W11 | 按方法及 ABI 差分 | 未测 |
| `timerfd_create` | 283 | 85 | 85 | 85 | F | C11 | 按方法及 ABI 差分 | 未测 |
| `eventfd` | 284 | — | — | — | F | W10 | 按方法及 ABI 差分 | 未测 |
| `fallocate` | 285 | 47 | 47 | 47 | P | F21 | 按底层卷与上游处理器逐模式测试，不能一律成功 | 未测 |
| `timerfd_settime` | 286 | 86 | 86 | 86 | F | C12 | 按方法及 ABI 差分 | 未测 |
| `timerfd_gettime` | 287 | 87 | 87 | 87 | F | C13 | 按方法及 ABI 差分 | 未测 |
| `accept4` | 288 | 242 | 242 | 242 | F | N6 | 按方法及 ABI 差分 | 未测 |
| `signalfd4` | 289 | 74 | 74 | 74 | F | W11 | 按方法及 ABI 差分 | 未测 |
| `eventfd2` | 290 | 19 | 19 | 19 | F | W10 | 按方法及 ABI 差分 | 未测 |
| `epoll_create1` | 291 | 20 | 20 | 20 | F | W4 | 按方法及 ABI 差分 | 未测 |
| `dup3` | 292 | 24 | 24 | 24 | F | F6 | 按方法及 ABI 差分 | 未测 |
| `pipe2` | 293 | 59 | 59 | 59 | F | W1 | 按方法及 ABI 差分 | 未测 |
| `inotify_init1` | 294 | 26 | 26 | 26 | P | W12 | 只通知本环境可见事件 | 未测 |
| `preadv` | 295 | 69 | 69 | 69 | F | F11 | 按方法及 ABI 差分 | 未测 |
| `pwritev` | 296 | 70 | 70 | 70 | F | F11 | 按方法及 ABI 差分 | 未测 |
| `rt_tgsigqueueinfo` | 297 | 240 | 240 | 240 | F | P31 | 按方法及 ABI 差分 | 未测 |
| `perf_event_open` | 298 | 241 | 241 | 241 | E+ENODEV | R | 按 R 规则 | 未测 |
| `recvmmsg` | 299 | 243 | 243 | 243 | F | N12 | 按方法及 ABI 差分 | 未测 |


### 300–336

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `fanotify_init` | 300 | 262 | 262 | 262 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `fanotify_mark` | 301 | 263 | 263 | 263 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `prlimit64` | 302 | 261 | 261 | 261 | F | P17 | 按方法及 ABI 差分 | 未测 |
| `name_to_handle_at` | 303 | 264 | 264 | 264 | E/EOPNOTSUPP | R | 按 R 规则 | 未测 |
| `open_by_handle_at` | 304 | 265 | 265 | 265 | E/EOPNOTSUPP | R | 按 R 规则 | 未测 |
| `clock_adjtime` | 305 | 266 | 266 | 266 | C/CAP_SYS_TIME | R | 按 R 规则 | 未测 |
| `syncfs` | 306 | 267 | 267 | 267 | F | F17 | 按方法及 ABI 差分 | 未测 |
| `sendmmsg` | 307 | 269 | 269 | 269 | F | N12 | 按方法及 ABI 差分 | 未测 |
| `setns` | 308 | 268 | 268 | 268 | F | P43 | 按方法及 ABI 差分 | 未测 |
| `getcpu` | 309 | 168 | 168 | 168 | F | C14 | 按方法及 ABI 差分 | 未测 |
| `process_vm_readv` | 310 | 270 | 270 | 270 | F | M11 | 按方法及 ABI 差分 | 未测 |
| `process_vm_writev` | 311 | 271 | 271 | 271 | F | M11 | 按方法及 ABI 差分 | 未测 |
| `kcmp` | 312 | 272 | 272 | 272 | C/CAP_SYS_PTRACE | R | 按 R 规则 | 未测 |
| `finit_module` | 313 | 273 | 273 | 273 | C/CAP_SYS_MODULE | R | 按 R 规则 | 未测 |
| `sched_setattr` | 314 | 274 | 274 | 274 | P | P29 | 最小调度兼容行为，测大小、未知字段与特权校验 | 未测 |
| `sched_getattr` | 315 | 275 | 275 | 275 | P | P29 | 最小调度兼容行为，测大小、未知字段与特权校验 | 未测 |
| `renameat2` | 316 | 276 | 276 | 276 | F | F33 | 按方法及 ABI 差分 | 未测 |
| `seccomp` | 317 | 277 | 277 | 277 | P | X7 | SET_MODE_FILTER，零标志或 TSYNC，验证过滤确实先于调用 | 未测 |
| `getrandom` | 318 | 278 | 278 | 278 | F | C15 | 按方法及 ABI 差分 | 未测 |
| `memfd_create` | 319 | 279 | 279 | 279 | F | F47 | 按方法及 ABI 差分 | 未测 |
| `kexec_file_load` | 320 | 294 | 294 | 294 | C/CAP_SYS_BOOT / E+ENOSYS | R | x86 和 Arm 拒绝分支不同，均不可改变宿主 | 未测 |
| `bpf` | 321 | 280 | 280 | 280 | P | X8 | 以 CGROUP_DEVICE 的装载、查询、附加范围为界，不能假定已有真实设备拦截 | 未测 |
| `execveat` | 322 | 281 | 281 | 281 | F | P4 | 按方法及 ABI 差分 | 未测 |
| `userfaultfd` | 323 | 282 | 282 | 282 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `membarrier` | 324 | 283 | 283 | 283 | P | M12 | 按平台报告命令能力，逐项验证 query、注册和失效 | 未测 |
| `mlock2` | 325 | 284 | 284 | 284 | P | M9 | 按基线核对校验、拒绝或弱化结果，不宣称取得硬件锁页权 | 未测 |
| `copy_file_range` | 326 | 285 | 285 | 285 | F | F12 | 按方法及 ABI 差分 | 未测 |
| `preadv2` | 327 | 286 | 286 | 286 | P | F11 | 不要求非零 RWF 选项，核对偏移 −1 和部分结果 | 未测 |
| `pwritev2` | 328 | 287 | 287 | 287 | P | F11 | 不要求非零 RWF 选项，核对偏移 −1 和部分结果 | 未测 |
| `pkey_mprotect` | 329 | 288 | 288 | 288 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `pkey_alloc` | 330 | 289 | 289 | 289 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `pkey_free` | 331 | 290 | 290 | 290 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `statx` | 332 | 291 | 291 | 291 | F | F23 | 按方法及 ABI 差分 | 未测 |
| `io_pgetevents` | 333 | 292 | 292 | 292 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `rseq` | 334 | 293 | 293 | 293 | P | X9 | 按平台登记、注销或真实不支持，不能登记成功却不处理抢占 | 未测 |
| `uretprobe` | 335 | — | — | — | E+ENOSYS | R | 按 R 规则 | 未测 |
| `uprobe` | 336 | — | — | — | E+ENOSYS | R | 按 R 规则 | 未测 |


### 424–449

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `pidfd_send_signal` | 424 | 424 | 424 | 424 | F | P31 | 按方法及 ABI 差分 | 未测 |
| `io_uring_setup` | 425 | 425 | 425 | 425 | P | X10 | 核对功能开关、授权和队列大小，基线 setup flags 为 0 | 未测 |
| `io_uring_enter` | 426 | 426 | 426 | 426 | P | X11 | 核对功能开关、fd、提交和等待，基线仅允许 GETEVENTS 位 | 未测 |
| `io_uring_register` | 427 | 427 | 427 | 427 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `open_tree` | 428 | 428 | 428 | 428 | F | X12 | 按方法及 ABI 差分 | 未测 |
| `move_mount` | 429 | 429 | 429 | 429 | P | X13 | 不要求 SET_GROUP、BENEATH | 未测 |
| `fsopen` | 430 | 430 | 430 | 430 | P | X14 | 不要求取得文件系统诊断消息 | 未测 |
| `fsconfig` | 431 | 431 | 431 | 431 | P | X15 | SET_FLAG、SET_STRING、CMD_CREATE，核对创建时的推迟校验 | 未测 |
| `fsmount` | 432 | 432 | 432 | 432 | P | X16 | 不要求 NOSYMFOLLOW、IDMAP、atime 类属性 | 未测 |
| `fspick` | 433 | 433 | 433 | 433 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `pidfd_open` | 434 | 434 | 434 | 434 | F | P39 | 按方法及 ABI 差分 | 未测 |
| `clone3` | 435 | 435 | 435 | 435 | P | P3 | 不要求 NEWTIME、SYSVSEM 或 set_tid 列表，核对参数大小和尾部 | 未测 |
| `close_range` | 436 | 436 | 436 | 436 | F | F5 | 按方法及 ABI 差分 | 未测 |
| `openat2` | 437 | 437 | 437 | 437 | F | F3 | 按方法及 ABI 差分 | 未测 |
| `pidfd_getfd` | 438 | 438 | 438 | 438 | F | F7 | 按方法及 ABI 差分 | 未测 |
| `faccessat2` | 439 | 439 | 439 | 439 | F | F25 | 按方法及 ABI 差分 | 未测 |
| `process_madvise` | 440 | 440 | 440 | 440 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `epoll_pwait2` | 441 | 441 | 441 | 441 | F | W6 | 按方法及 ABI 差分 | 未测 |
| `mount_setattr` | 442 | 442 | 442 | 442 | P | X17 | 不要求 IDMAP、NOSYMFOLLOW、RELATIME 和 UNBINDABLE | 未测 |
| `quotactl_fd` | 443 | 443 | 443 | 443 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `landlock_create_ruleset` | 444 | 444 | 444 | 444 | P | X18 | 基线 ABI 1–3，文件系统权限及 PATH_BENEATH，检查权限收窄 | 未测 |
| `landlock_add_rule` | 445 | 445 | 445 | 445 | P | X19 | 基线 ABI 1–3，文件系统权限及 PATH_BENEATH，检查权限收窄 | 未测 |
| `landlock_restrict_self` | 446 | 446 | 446 | 446 | P | X20 | 基线 ABI 1–3，文件系统权限及 PATH_BENEATH，检查权限收窄 | 未测 |
| `memfd_secret` | 447 | 447 | 447 | — | E+ENOSYS | R | 按 R 规则 | 未测 |
| `process_mrelease` | 448 | 448 | 448 | 448 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `futex_waitv` | 449 | 449 | 449 | 449 | E+ENOSYS | R | 按 R 规则 | 未测 |


### 450–469

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `set_mempolicy_home_node` | 450 | 450 | 450 | 450 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `cachestat` | 451 | 451 | 451 | 451 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `fchmodat2` | 452 | 452 | 452 | 452 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `map_shadow_stack` | 453 | 453 | 453 | 453 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `futex_wake` | 454 | 454 | 454 | 454 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `futex_wait` | 455 | 455 | 455 | 455 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `futex_requeue` | 456 | 456 | 456 | 456 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `statmount` | 457 | 457 | 457 | 457 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `listmount` | 458 | 458 | 458 | 458 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `lsm_get_self_attr` | 459 | 459 | 459 | 459 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `lsm_set_self_attr` | 460 | 460 | 460 | 460 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `lsm_list_modules` | 461 | 461 | 461 | 461 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `mseal` | 462 | 462 | 462 | 462 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `setxattrat` | 463 | 463 | 463 | 463 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `getxattrat` | 464 | 464 | 464 | 464 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `listxattrat` | 465 | 465 | 465 | 465 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `removexattrat` | 466 | 466 | 466 | 466 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `open_tree_attr` | 467 | 467 | 467 | 467 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `file_getattr` | 468 | 468 | 468 | 468 | E+ENOSYS | R | 按 R 规则 | 未测 |
| `file_setattr` | 469 | 469 | 469 | 469 | E+ENOSYS | R | 按 R 规则 | 未测 |


### 470–471

| 名称 | x86 | Arm | RV | LA | Sentry | Unix 或扩展 | 基线边界与单列检查 | 实测 |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- |
| `listns` | 470 | 470 | 470 | 470 | E+ENOSYS | R | Linux 6.19 起，按 R 规则 | 未测 |
| `rseq_slice_yield` | 471 | 471 | 471 | 471 | E+ENOSYS | R | Linux 7.0 起，按 R 规则 | 未测 |
