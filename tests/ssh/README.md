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

## OpenSSH 试验

`--server openssh` 用于独立复现原版 OpenSSH 的限制。G7 ARM64 实测 Alpine openssh-server 10.6_p2-r0 能安装、生成密钥、校验配置并监听。新连接在权限分离阶段调用 chroot("/var/empty") 返回 ENOSYS，SSH 客户端退出 255。保留该失败用例，未绕过权限分离。默认服务端选用 Alpine 原版 Dropbear。
