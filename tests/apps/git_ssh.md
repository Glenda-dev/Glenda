# 用 Git 经 OpenSSH 访问 Glenda

在仓库根目录准备统一介质、三套 Alpine 根卷与动态探针。宿主需要 Python 3.11+、Git、OpenSSH 客户端、e2fsprogs 和对应平台的 QEMU 与固件。来宾须能连接 Alpine 3.25 main 官方 HTTPS 源。用待验收介质发布的 SHA-256 设置 `SHA`。下例使用 G28。修改 `IMAGE` 和 `SHA` 可测其他版本。CPU 编号和可选的空闲内存下限按本机调整，每次引导前最多等待十分钟。

```sh
set -eu
umask 077
out=$(mktemp -d /tmp/git-ssh.XXXXXXXX)
IMAGE=target/image/glenda-alpine/release/universal
SHA=cf84aac86dee6a0cffcc95aae587c6e384a545b42673fe06797762f2fa5b508c
for arch in aarch64 riscv64 x86_64
do
  taskset -c 28 python3 -B tests/apps/git_ssh.py "$arch" "$out/$arch.json" \
      --image "$IMAGE" --sha256 "$SHA" --min-free-mib 6656
done
python3 -B tests/apps/git_ssh_report.py "$out" --sha256 "$SHA" >"$out/report.json"
printf '%s\n' "$out"
```

每轮从已校验的基础卷克隆一个独立写层。来宾用 apk 验证官方索引并安装 git 和 openssh-server，同时检查 openssh-keygen 依赖。sshd 仅允许公钥认证，禁止转发。测试使用独立来宾的 root 账号，无需改动现有账号或登录策略。宿主只开放临时回环端口，不读取用户的 Git 配置、SSH 配置、密钥或代理。来宾自行生成主机密钥，宿主通过首次启动的受控串口固定其公钥，重启继续严格匹配同一公钥。每次启动均验证错误客户端和错误主机密钥分别被拒绝，再核对合法登录的输出及退出码 37。

宿主在临时目录创建内容固定的提交。首次推送到来宾新建的裸仓库后，从另一个空目录克隆，再推送第二个提交，读端执行 fetch 和快进合并。重启后的新克隆必须还原相同的两个提交、32 KiB 二进制文件和 UTF-8 文本。每次启动均在两端执行 git fsck --full --strict，从来宾直接读出二进制对象复核，并在正常关机后执行 e2fsck -fn。第一次关机后卷摘要必须与重启输入一致。主机密钥跨重启保存在来宾卷内，客户端授权每次关机前移除。所有私钥、原始控制台记录、Git 工作区与写层均在临时目录中，退出时清理。

结果中的 layers 按首启前、首启后、重启后排列，包含密钥生成及时间等随机因素，各轮摘要会不同。复核时比较同一轮的卷衔接及跨架构的提交与内容摘要。软件源会更新，另记当次签名索引摘要和软件版本。本流程只验证临时来宾上的正常重启，不向外部 Git 仓库读写。

## G28 实测

[脱敏汇总](git_ssh_results.json) 对应产品提交 `cd8c809f1435f819f1f25625206b38439da5aa9c`。宿主使用 Git 2.98.0 和 OpenSSH 10.6p2，三种来宾均安装 Git 2.56.1-r0 和 openssh-server 10.6_p2-r0。aarch64、riscv64、x86_64 各启动两次，合计完成 6 次推送、6 次克隆、3 次独立 fetch、12 次 Git 完整性检查和 6 次离线卷检查。每次启动的两项身份反例及退出码检查均通过。三个临时仓库最终指向同一个提交 `9495dfeeb219fab4fe8c487b6cc9adbf8b722fc8`，此处的 ID 仅指测试数据。

汇总器检查三份成功记录中的架构、介质、提交、文件摘要、计数和卷摘要是否符合预期。原始日志和密钥随临时目录清理。独立复验需重新执行上面的命令。

使用 `54a164109338492aacc97c70a28ff3bec5aabdc7` 的新构建和独立卷又运行了六次引导。[第二轮记录](git_ssh_repeat.json)中三架构的文件摘要和提交序列与首轮一致。两轮各自验证了卷衔接，没有跨轮共用 SSH 身份。
