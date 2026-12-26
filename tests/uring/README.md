# io_uring 用户态探针

从仓库根目录运行，需要 Clang、LLD、Linux UAPI 头、对应架构的 Alpine `probe-sysroot`。来宾实测另需[系统卷和启动环境](../apps/README.md)。每轮选一个新标签。

```sh
python3 -B -m unittest discover -s tests/uring
python3 -B tests/uring/probe.py --host
IMAGE=target/image/glenda-alpine/release/universal
python3 -B tests/uring/probe.py uring1 --image "$IMAGE"
python3 -B tests/uring/probe.py uring1 --image "$IMAGE" --replay
```

默认依次测试 aarch64、riscv64、x86_64，可加 `--arch loongarch64` 单独运行龙架构，或用 `--arch aarch64 riscv64 x86_64 loongarch64` 测四架构。每个架构使用独立的系统卷副本。正常退出后执行只读 fsck，再自动回放。单独的 `--replay` 重新编译探针，核对镜像、卷和探针摘要、命令及串口、系统调用轨迹、关机和 fsck 日志。原始记录保存在 `target/apps-work/<标签>/<架构>`，仅供本地核验。

[探针](uring.c)直接使用 Linux 的系统调用及 `<linux/io_uring.h>`，按 setup 返回的偏移访问共享队列。使用反向 SQ 索引和 64 位用户标识，按标识核对每个 CQE，允许完成顺序与提交顺序不同。除环回和文件读写外，还检查错误返回、短读、EOF、文件偏移以及关闭原 fd 后副本仍可提交。

宿主对照需要 Linux 允许 io_uring。宿主要求 FSYNC 成功。Glenda 首批实现要求该操作在 CQE 中返回 `-EOPNOTSUPP`，注册调用返回 `ENOSYS`。另在来宾中填满 CQ，检查部分提交、满队列拒绝、释放空间后继续提交。宿主不要求采用相同的溢出策略。默认探针的 GETEVENTS 使用已提交的工作。

## 适用范围

每个地址空间最多同时持有 8 个环，每个环最多 64 项 SQ 和 128 项 CQ。支持 flags 为零的创建、单映射队列、独立 SQE 页、NOP 和常规文件的 READ、WRITE。提交时同步完成文件操作，等待和就绪通知可跨线程。关闭描述符、撤销映射或切换地址空间会中止相应的等待。注册缓冲区或文件、SQPOLL、链接操作及通用异步设备 I/O 尚未实现。另见 [Alpine liburing 包实测](liburing/README.md)。

## 线程等待和就绪通知

`--wait` 和 `--notify` 分别选择独立探针。宿主对照、来宾启动和重放使用相同选项。

```sh
python3 -B tests/uring/probe.py --host --wait
python3 -B tests/uring/probe.py --host --notify
for mode in wait notify; do
    python3 -B tests/uring/probe.py "${mode}1" "--$mode" --image "$IMAGE" --arch aarch64 riscv64 x86_64 loongarch64
    python3 -B tests/uring/probe.py "${mode}1" "--$mode" --image "$IMAGE" --arch aarch64 riscv64 x86_64 loongarch64 --replay
done
```

[等待探针](waits.c)要求另一线程提交 NOP 唤醒空队列的 GETEVENTS。随后验证信号打断时已提交前缀的返回数量、文件偏移、内容与 CQE，最后检查空队列等待的 EINTR。

[通知探针](notify.c)先复制环描述符并关闭原件。通过 ppoll、pselect6 和 epoll_pwait 核对 SQ 满时不可写、CQ 非空时可读、消费后可读状态清除。三个阻塞等待分别由另一线程提交 NOP 唤醒。还验证水平触发、两次等待之间清空并重填 CQ 的边沿触发、最后关闭后的 POLLNVAL 和 epoll 清理。Glenda 另要求解除 SQE 映射后报告 POLLERR、EPOLLERR，enter 返回 EFAULT。宿主 Linux 的映射生命周期不同，跳过该项。

两种探针均用 15 秒看门狗。短暂让出 CPU 只用于安排线程，来宾重放还必须按顺序看到实际挂起、其他线程提交或发信号、等待者恢复。通知重放以程序输出的唯一完成标记区分探针和其后 shell 的终端轮询，并拒绝完成后多出的环操作。动态 musl 构建从宿主取得 Linux UAPI 头文件，来宾不需安装开发包。原版 Alpine 动态库另见 [liburing 测试](liburing/README.md)。
