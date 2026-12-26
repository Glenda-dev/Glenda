# Linux 文件 AIO 和 nginx

[Linux Persona](../../services/persona/linux/guest/aio.go) 实现 LP64 小端的 `io_setup`、`io_submit`、`io_getevents`、`io_cancel` 和 `io_destroy`。RV64 和 ARM64 使用 asm-generic 编号，AMD64 按 x86-64 编号转换。每个进程组共享自己的上下文，fork 子进程没有父进程的句柄。成功替换进程映像和进程退出都会回收上下文，失败的 exec 保留原状态。

普通文件的 PREAD 和 PWRITE 在提交时完成，使用已有的定位读写及共享映射同步逻辑。提交前检查访问模式和可选的 eventfd。完成队列保存调用方数据、请求地址数值及结果，不持有用户缓冲区、打开文件或借出的页。等待方按最小数量、截止时间和信号恢复。已交付的前缀优先于后续错误或中断。队列到达配置上限时，单个新提交返回 EAGAIN，批量提交返回已接受的数量。

全局有 16 个上下文，每个最多 256 个完成事件。句柄仅供系统调用使用。直接解引用映射环的 libaio 快速路径、后台并行磁盘 I/O、任意 opcode 和 RWF 标志目前均不支持。已完成的请求没有可撤销阶段。`io_cancel` 对这类请求返回 EINVAL。eventfd 计数已满时在修改文件之前拒绝提交。尚无吞吐量提升结论。

## 实测

三架构使用同一张候选启动盘 `10b3c0ef49f9a731dc4b7cf7597015afff5b281525ae3f78fbe01f74df3a5a88`。测试使用单 vCPU、2 GiB 和 QEMU TCG。

- [动态 musl 探针](aio.c) 在 x86_64 Linux 和三种 Glenda 来宾中分别验证定位读写、描述符错误、部分提交、epoll 通知、超时、线程间唤醒、进程隔离、执行替换以及设置 SA_RESTART 后的信号中断。仅 Glenda 检查固定容量及其复用。[三次来宾回放](aio-results.json)每次观察到一次显式销毁成功、16 个句柄经 exec 回收、32 个经进程退出回收及两次 SIGALRM。中断调用的值在信号帧内恢复，由探针检查，调用计数只包括普通返回。
- [nginx 1.30.9-r0 与 Python 3.14.11-r0](nginx-aio-results.json) 通过来宾 apk 安装。每架构在首启和同盘重启后各运行一次 sendfile 和一次 `sendfile off`、`aio on`。两种配置都逐字节验证完整响应、非对齐 Range 以及条件请求的空 304 响应。六次 AIO 运行各记录 13 次提交、9 次取回、13 个完成，共读取 389,168 字节。六次重放均未观察到 ENOSYS。
- 首轮验证器要求 nginx 自行调用 `io_destroy`，因真实 worker 随进程退出回收而失败。后续运行逐一核对同一任务和上下文的读操作、字节数、取回数、退出时队列已空且已释放、正常退出状态。报告单独保留 `io_destroy=0` 和 `released_on_exit=1`。验证器拒绝缺少两种回收记录、重复回收、错误上下文和错误字节数。

## 复测

使用全新目录，准备应用测试所需的 sysroot、网络探针、系统卷与签名启动盘。原始卷和串口仅在本地保存。重放时保持原路径和构建工具链。

```sh
set -eu
umask 077
IMAGE=$PWD/target/image/glenda-alpine/release/universal
OUT=$(mktemp -d)
python3 -B tests/apps/aio.py --host
python3 -B tests/apps/aio.py RawAIO --work "$OUT" --image "$IMAGE"
python3 -B tests/apps/aio.py RawAIO --work "$OUT" --image "$IMAGE" --replay
for arch in aarch64 riscv64 x86_64; do
    python3 -B tests/apps/web.py "$arch" --image "$IMAGE" --apps python3 nginx \
        --trace --nginx-static --nginx-aio --output "$OUT/$arch"
done
python3 -B tests/apps/web_summary.py "$OUT/aarch64" "$OUT/riscv64" "$OUT/x86_64"
```

也可给 [integration.py](integration.py) 的实测与回放同时传入 `--nginx-static --nginx-aio`。旧镜像只启用原有场景即可复查其历史记录。
