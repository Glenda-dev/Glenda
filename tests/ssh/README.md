# 用 SSH 操作 Glenda 来宾

从仓库根目录运行。宿主需要 Python 3.11 或更新版本、OpenSSH 客户端和 ssh-keygen、QEMU 固件、debugfs、e2fsck。准备目标架构的 Alpine system.ext4、网络探针及其清单。镜像目录应含 glenda.img 与 boot.index。

```sh
IMAGE=target/image/glenda-alpine/release/universal
python3 -B tools/selfhost/ssh.py aarch64 --image "$IMAGE" --shell
```

默认在来宾内通过 HTTPS 从 Alpine v3.25 main 获取索引，以来宾原有 apk 密钥验签并安装 Dropbear。若已准备签名软件包镜像，可离线运行。首次下载和验签工具链镜像需要较大空间。每次运行单独克隆根卷，退出会删除本次根卷，交互创建的文件也会随之删除。

```sh
python3 -B tools/selfhost/packages.py --arch aarch64
python3 -B tools/selfhost/ssh.py aarch64 --image "$IMAGE" --mirror target/selfhost-apk --shell
python3 -B tests/ssh/test_client.py
```

架构参数可替换为 riscv64 或 x86_64。省略 `--shell` 时仅做自动检查。工具为 QEMU 分配随机端口，转发 `127.0.0.1` 到来宾 `10.0.2.15:2222`。客户端私钥只在宿主的临时目录内。来宾创建一次性主机密钥，宿主通过串口读取主机公钥并严格检查 known_hosts。服务端禁用密码认证和端口转发，登录账户为隔离来宾的 root。脚本拒绝接管已有的 /root/.ssh 目录。测试仅适用于私有试用卷，结束后删除授权和密钥，不更改原始根卷的登录策略。

自动测试在独立连接间传输 1024 个随机字节，核对架构、文件内容及退出码 37。随后检查合并日志和退出码 12，强制申请 PTY，验证标准输入、标准输出均为终端，执行 shell 计算并退出 23。正常关机后只读检查卷。在命令输出指定的目录中保留 report.json，可用 `--output` 选择新目录。主机上的本地单测单独检查输出流，不能代替来宾测试。

## 三架构复测

G12 通用引导镜像的 SHA-256 为 `c36d7a70458e0739254a3525e6faa9b9bf3208f254e866c0fa9b546a542f6674`。aarch64、riscv64、x86_64 均通过来宾内的 apk 验签和离线安装 Dropbear 2026.95-r0，完成上述四次连接、授权移除、临时目录清理与卷检查。测量宿主保留 `target/apps-work/ssh12-<架构>/report.json`。G11 记录到 execveat 返回 ENOSYS（ARM64、RV64 为 281，AMD64 为 322）。G12 已支持该调用，本轮未记录 ENOSYS。ARM64 还在同一介质上实测了 `--shell`，tty 返回 /dev/pts/0，交互执行计算、uname、pwd 和 exit 后串口正常关机。[精简结果](../apps/results.json) 中的报告摘要对应自动测试。

## 已启动的自举来宾

在构造 QEMU 命令之前进入 `with ssh.Forward() as f`，用 `f.forward(cmd)` 修订 QEMU 用户网络参数。等待来宾完成 apk 安装后，在串口保留下一条 `/ # ` 提示符。已经读过提示符时传 `prompted=True`。

```python
with f.connect(guest) as client:
    result = client.run("uname -m")
    result.check_returncode()
    with build_log.open("wb") as log:
        result = client.run("sh /root/build.sh", timeout=7200, log=log)
    result.check_returncode()
```

`client.run` 的 data 参数接收字节。默认分别返回 stdout、stderr 字节串。传入 log 时合并两者至打开的二进制文件。测试过程不要打印或传输秘密。离开连接上下文后，调用方继续控制串口和关机。

## 原版 OpenSSH

默认服务端仍为 Dropbear。G7 的 ARM64 来宾曾因权限分离阶段的 chroot("/var/empty") 返回 ENOSYS 而断开。G15 在 aarch64、riscv64、x86_64 都通过了原版 Alpine openssh-server 10.6_p2-r0 的四次独立连接。可用以下命令进入临时交互终端。

```sh
python3 -B tools/selfhost/ssh.py aarch64 --image "$IMAGE" --server openssh --shell
```

[脱敏结果](../apps/openssh-results.json)中每条连接的 chroot、no_new_privs 和 seccomp_filter 都记录系统调用返回值。测试在每次连接前后用串口命令划定范围，检查同一任务依次成功执行 chroot、prctl(38, 1) 和 prctl(22, 2)。跟踪只确认调用与返回，未保存 chroot 路径或过滤器内容。单独的 ABI 探针检查隔离和过滤行为。

每个架构的四个退出码依次为 0、37、12、23。测试核对 1024 字节随机文件往返、uname、合并输出、标准输入输出均为终端、tty 设备名和计算结果 42。每个 PTY 会话还观测到 sendmsg 和 recvmsg 各两次返回 1。这是字节计数，辅助数据的类型、持有和释放由独立的 SCM_RIGHTS 探针验证。

以下步骤使用新目录，串行复测三架构。IMAGE 指向构建目录，REVISION 由调用者提供该镜像对应的完整 Git 提交号。汇总工具计算镜像摘要，校验各次跟踪偏移与返回值，核对两套报告和登录清理结果。报告摘要每次会随运行变化。在线仓库的包版本也可能改变。

```sh
set -eu
umask 077
OUT=$(mktemp -d)
for arch in aarch64 riscv64 x86_64; do
    python3 -B tests/ssh/openssh.py "$arch" --image "$IMAGE" --output "$OUT/openssh/$arch"
    python3 -B tests/apps/events.py abi --image "$IMAGE" --work "$OUT" \
        --arch "$arch" --execveat --chroot --seccomp --rights
done
python3 -B tests/ssh/summarize.py "$OUT" --image "$IMAGE" --revision "$REVISION"
```

保留 OUT 供本地复核，勿发布私有卷或原始记录。SSH 测试退出时销毁临时卷及密钥。系统调用表仅记录偏移、任务槽、编号和返回值，登录事件额外区分两种 prctl 操作。脱敏摘要不包含密钥、临时端口、路径前缀或任务槽。
