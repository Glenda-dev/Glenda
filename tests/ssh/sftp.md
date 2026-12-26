# OpenSSH SFTP 同盘重启回归

在已有 Glenda Alpine 引导镜像和对应架构的 `system.ext4`、网络探针就绪后运行。宿主需有 QEMU、OpenSSH 的 `ssh`、`ssh-keygen` 和 `sftp`、e2fsprogs（含 debugfs）。首次引导通过来宾网络访问 Alpine 官方仓库。输出目录必须尚不存在。

```sh
python3 -B tests/ssh/test_sftp.py
TMPDIR=/tmp taskset -c 19 python3 -B tests/ssh/sftp.py aarch64 \
  --image target/image/glenda-alpine/release/universal --output target/reports/sftp/aarch64
```

首启核验索引签名，使用 apk 安装 openssh-server、openssh-keygen 和 openssh-sftp-server。sshd 使用软件包提供的独立 SFTP 程序。宿主批处理在来宾创建目录，上传 65,537 字节随机二进制文件，重命名、枚举并下载。来宾与宿主分别计算 SHA-256。关机后只读检查 ext4，再将同一私有卷交给新 QEMU 进程，核对前后整卷摘要。第二次引导检查已装版本及服务程序摘要，重新枚举和下载，核对内容，删除远端文件和目录并再次检查 ext4。

每次引导单独生成临时密钥。串口跟踪核对 OpenSSH 权限隔离、外部 sftp-server 启动和该进程成功执行的 `PR_SET_DUMPABLE(0)`。两次关机后还使用只读 debugfs 检查授权目录已删除，首轮核对落盘字节与临时文件清理，次轮确认传输目录消失。宿主只连接回环转发，沿用串口取得的主机公钥和严格检查策略。原始日志、私有卷和临时密钥随临时目录清除。输出目录仅保留 `report.json`，记录镜像、卷和传输摘要、包版本、重试次数及检查结果。报告只描述本次运行的观测值，无法从已删除的卷独立回放。

## 三架构结果

本轮候选盘和索引与从 GitHub [891acd1](https://github.com/Glenda-dev/Glenda/commit/891acd1e9e58e89144a39ba9208b80164d9bf02e) 全新克隆后生成的两份文件逐字节一致。三架构的 OpenSSH 包均为 `10.6_p2-r0`。[脱敏记录](sftp-results.json)保留每份原报告的摘要、镜像身份、仓库索引和程序摘要、首次和重启后的卷与文件摘要。报告不含登录材料。

| 架构 | 引导 | apk 重试 | 首次与重启下载 | 授权清理与卷检查 |
| --- | ---: | ---: | --- | --- |
| ARM64 | 2 | 1 | 均匹配原文件 | 两轮通过 |
| RV64 | 2 | 2 | 均匹配原文件 | 两轮通过 |
| AMD64 | 2 | 0 | 均匹配原文件 | 两轮通过 |

测试每台机器独立生成随机文件，各架构只比较自己的上传和下载内容。此回归验证文件传输功能，没有测量 SFTP 吞吐量。
