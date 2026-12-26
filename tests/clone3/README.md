# clone3 来宾验收

从项目根目录执行。每次指定未使用的输出目录，保留命令、串口和关机结果。所有修改仅写入初始摘要已经验证过的私有卷副本。

```sh
python -B tests/clone3/guest.py --image "$IMAGE" --debian target/debian/x86_64 --go x86_64
python -B tests/clone3/guest.py --image "$IMAGE" --debian target/debian/aarch64 aarch64
python -B tests/clone3/guest.py --image "$IMAGE" --debian target/debian/riscv64 riscv64
python -B tests/clone3/guest.py --image "$IMAGE" loongarch64
```

四架构的 musl 程序核对参数尺寸、扩展尾部、未支持命名空间的 ENOSYS、fork 写时复制、pidfd、共享地址空间的 vfork 正常退出和故障终止、CLEAR_SIGHAND 保留忽略的信号处理方式。故障子进程有意访问地址零，父进程必须观察到 SIGSEGV 并继续运行。汇编避免破坏暂停中父进程的栈。

指定 --debian 时从对应 Debian 13 初始卷取出动态加载器和 libc 2.41，检查 pthread 的 TLS 与 rseq、posix_spawn 成功和 ENOENT 回传。串口必须分别出现三次和五次返回正 PID 的 syscall 435，防止 libc 仅依靠旧 clone 回退通过。--go 另用主机 Go 编译静态 AMD64 程序，检查 os/exec 的成功输出和缺文件错误。

测试使用单 CPU。未覆盖 set_tid、cgroup、命名空间和任意共享组合。
