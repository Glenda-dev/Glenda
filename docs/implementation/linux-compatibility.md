# Linux 常用接口的行为与验证

下列实测覆盖 RV64、ARM64、AMD64、LoongArch64。各组结果绑定自己的镜像摘要，采用一次性 ext4 副本。系统调用错误检查包含用户指针、描述符、权限和资源上限等反例。

## 文件和映射

- `stat`、`fstat`、`fstatat` 与 `statx` 共用一次路径或描述符查询。文件服务在这次调用的返回值中附带挂载身份。Linux persona 根据请求选择普通 ID 或不重复的 ID，返回挂载根属性。绑定根目录保留源设备号并取得新挂载 ID。匿名管道、套接字和 eventfd 不报告命名空间挂载身份。[四架构探针](statx-four.json)对照 `/proc/self/mountinfo`，检查了只读重挂载、卸载后再挂载、符号链接和空路径。
- [OFD 文件锁](../../tests/apps/ofd.c)覆盖重复描述符、跨进程冲突和阻塞等待。[FIFO 和进程属性](../../tests/apps/proc_fifo.c)覆盖打开端点时的同步、进程名称及优先级查询。优先级数值检查不代表多 CPU 调度能力。
- [内存锁](../../tests/apps/memlock.c)以线程组为单位按 4 KiB 虚拟页计数。重叠区域只记一次，锁定范围受 `RLIMIT_MEMLOCK` 和 `CAP_IPC_LOCK` 约束。当前每组可保存 128 个不相邻区间。物理页已常驻，`MLOCK_ONFAULT` 使用同一常驻后端。测试覆盖 `mlock2`、`mlockall`、映射变化、锁定页统计、权限和错误码。
- [inotify](../../tests/inotify/probe.c)检查目录、重命名事件配对、文件属性与内容变化、删除后仍打开的文件、共享描述符、就绪通知和取消监听。

## 终端和进程现场

[终端实现](../../services/unix/unix-terminal/guest/ioctl.go)为串口和伪终端保留独立状态。36 字节的 `TCGETS` 和 44 字节的 `TCGETS2` 共享标志、行规程和控制字符。扩展设置支持编码波特率、`BOTHER` 自定义速率、输入速率跟随输出和刷新输入。速率是来宾可读回的终端属性，虚拟串口不按该速率限制 QEMU 吞吐。登录探针只记录 ECHO 位，并要求同一进程的设置调用成功、出现口令提示和读操作进入等待。[vhangup](vhangup.json)在四架构各自核对了无控制终端、非特权拒绝、撤销、旧别名及重新获取会话。

LoongArch64 根据 CPUCFG.2 选择 LSX 或 LASX。内核只在拥有完整保存和恢复路径时公布对应的 AT_HWCAP 位。控制页保留原来 32 个 LSX 寄存器的低半部，字 255 标识扩展可用性，字 256 至 319 存放 LASX 高半部。新程序清零向量状态。信号现场按 [Linux LoongArch sigcontext](https://github.com/torvalds/linux/blob/v6.12/arch/loongarch/include/uapi/asm/sigcontext.h) 对齐，测试同时检查八个浮点条件码和 FCSR。同一镜像通过默认 LA464 的 256 位探针及关闭 LASX 的 128 位探针。详见[上下文测试](../../tests/context/README.md)。

## 复验

准备四架构 Alpine 系统卷、动态 musl 探针依赖和四目标镜像。每次使用新的输出目录。仓库根目录可运行以下命令。

```sh
go test -tags glendaguest ./services/persona/linux/guest
go test ./tests/guestterminal ./services/unix/unix-files/guest
arches="aarch64 riscv64 x86_64 loongarch64"
dir=$(mktemp -d "$PWD/target/compat.XXXXXXXX")
img=target/image/glenda-alpine/release/universal
python3 -B tests/apps/posix_probe.py --image "$img" --output "$dir/posix" $arches
python3 -B tests/context/guest.py --image "$img" --output "$dir/context" $arches
python3 -B tests/context/guest.py --image "$img" --output "$dir/lsx" --lsx-only loongarch64
python3 -B tests/vhangup/guest.py --image "$img" --output "$dir/hangup" $arches
python3 -B tests/vhangup/replay.py --image "$img" --output "$dir/hangup" $arches
python3 -B tests/inotify/guest.py --image "$img" --output "$dir/notify" $arches
```

[Debian 实测](../../tests/debian/README.md)记录 glibc、getty、PAM、网络与包管理。[应用测试](../../tests/apps/README.md)另行检查 Python、nginx、Node.js 及 OpenSSH。LoongArch64 上原厂 OpenSSH 包的沙箱能力和显式启用 seccomp 的辅助程序分别报告，见[两种 OpenSSH 配置](../../tests/ssh/README.md)。
