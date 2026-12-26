# Debian 故障与同盘恢复

适用于 AMD64、ARM64 和 RV64 的 Debian 13 已配置服务卷，预装 dpkg、Python 3、Debian 归档中的未安装 hello.deb。必须使用可信制卷清单。运行时只操作 `/tmp` 下 0700 临时目录中的 0600 私有副本。测试不替换原卷，不修改发布选择，不保留完整虚拟盘。每案两次启动均为单核，使用 `glenda.log=audit init=/bin/sh`，两次之间不会从宿主修复或改写来宾盘。

| 案例 | 对照 Alpine | Debian 触发方式 | 复核要求 |
| --- | --- | --- | --- |
| journal | recovery | 从 Glenda 镜像提取并按 boot.index 核对 FatELF，在 glenda_committed 用 GDB 硬断点停止并 SIGKILL QEMU | 日志内有包含随机标记的已提交事务，主数据区未被写回。重启找到标记，日志序号前进，dpkg 状态摘要不变 |
| install | mounted、interruption | dpkg --unpack 的 post-invoke 钩子完成 sync 并暂停，确认提交和刷盘后 SIGKILL QEMU | 现场仍有 needs_recovery，重启必须处于 unpacked。执行 dpkg --configure -a，检查版本、Hello 实际输出和所有包状态 |
| blocks | saturated | debugfs 在私有副本保留少量可用块，来宾写满后用 dpkg 尝试解包 | 写入返回 ENOSPC，dpkg 退出 2 并明确报空间不足。盘上空闲块为零且仍有充足 inode |
| inodes | 额外独立项 | debugfs 创建空文件并留下 8 个 inode，来宾继续创建文件至耗尽，再执行 dpkg | 创建返回 ENOSPC，dpkg 同样拒绝。盘上空闲 inode 为零且仍有充足块。Linux 未为此定义独立的 ENOINODE |

两种耗尽均要求同盘重启、找不到 hello 包及程序、dpkg 状态库原始字节不变。四案均检查 dpkg --audit、退出码、刷盘、环境回收、只读 e2fsck、镜像身份及原卷摘要。异常掉电只用于前两案，后两案是故障后的正常关机。重启前不会在断电现场运行 e2fsck。

## 运行与回放

宿主需要 Debian 基础回归的依赖，以及 mtools、GNU nm 和支持目标架构的 GDB。每轮只启动一台虚拟机。与常规 check.py 一致，256 MiB、512 MiB、1 GiB、2 GiB 和 4 GiB 卷对应 2、3、4、8 和 10 GiB 来宾内存。另为宿主、临时盘和固件保留空间。固件变量盘按架构复制到本次私有目录，退出后删除。journal 案例仅通过临时目录内的 Unix 套接字连接 QEMU 的 GDB 接口。

以下示例使用已配置卷，arch 可替换为 aarch64 或 riscv64。历史 256 MiB 记录回放必须继续指定原始服务卷。

```sh
set -eu
arch=x86_64
for case in journal install blocks inodes; do
    set -- "$arch" "$case" --disk "target/debian/accepted/$arch/system.ext4" \
        --image target/selfhost-dev/cmd40q13 --output "target/reports/debian-faults/$arch/$case"
    python3 -Bu tests/debian/faults.py "$@"
    python3 -B tests/debian/faults.py "$@" --replay
done
python3 -B -m unittest discover -s tests/debian
```

输出路径必须是新目录。块耗尽使用 debugfs fallocate 分配未写入的 ext4 区段，不在宿主写满填充文件。回放对全零块保留稀疏区。4 GiB 卷的散列和 inode 填充仍会增加时间。每个目录中的三个 delta 文件仅记录与原卷不同的压缩块，保留在可信私有目录内，不能作为启动盘或发布物。回放时以原卷和差量在临时目录分别重建启动前、首次停止后和最终卷，逐个核对盘摘要，对干净卷重新执行只读 fsck。原始串口、输入偏移、带标签的退出码、启动记录、GDB 记录和重建后的日志区共同决定结果，不启动 QEMU。回放仍需相同的原卷、镜像及其清单。

## 边界

- 本地包中断发生在解包后、配置完成前。没有模拟 Alpine 局域网镜像暂停 TLS 传输、libmagic 依赖解压中断或 apk 文件布局。hello 的依赖已满足，无法用这个夹具证明依赖部分安装后的回滚。
- 本项没有测试 DNS、缺路由、错误证书或损坏签名索引。这些是独立的网络和仓库故障，不能从本地 dpkg 结果推断。
- Debian 测试不接入 Alpine 发布选择器。失败副本一律销毁，原卷摘要保持不变。结果不证明部署器的事务发布、真实机器断电或介质损坏恢复。
