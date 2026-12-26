# 用 SSH 操作 Glenda 来宾

## 从构建工具直接登录

准备[宿主工具和 Alpine 基线卷](../../README.md#host-setup)后，直接选择一个架构构建和启动。第一条命令通过 Alpine 公网源获取 Dropbear。后两条需要已准备的[签名软件包镜像](../../tools/selfhost/README.md#准备外部依赖)。

```sh
cargo xtask --config aarch64-alpine run --disk target/alpine --ssh
cargo xtask --offline --config riscv64-alpine run --disk target/alpine --ssh
cargo xtask --offline --config x86_64-alpine run --disk target/alpine --ssh
```

每次使用新建的临时卷，来宾退出后删除。保留串口用于建立首次授权和关机。通过回环端口登录后，标准终端和退出码交给前台 SSH 会话。AMD64 复用 `GLENDA_X86_ACCEL`，默认 TCG。此处三台虚拟机均实测 TCG，未实测 KVM。

[三架构实测](xtask-results.json)使用当前入口分别打包单架构 GPT。每台机器通过 apk 离线安装 Dropbear 2026.95-r0，验证实际伪终端、`uname -m`、退出 23、主机终端恢复、只读基线卷摘要和临时文件清理。用下列命令复测时不要同时为相同架构启动其他临时 SSH 会话。

```sh
python3 -B tests/ssh/xtask.py --output target/reports/xtask-ssh
```

### LoongArch64

准备 LoongArch64 的 Alpine 基线卷和对应 UEFI 固件后，可在线安装 Dropbear。选择国内镜像时可在命令前加 `GLENDA_ALPINE_MIRROR=tuna`。

```sh
cargo xtask --config loongarch64-linux run --disk target/alpine --ssh
```

要离线启动，先用宿主机准备四个已签名的 Dropbear 软件包。此操作复用 Alpine 基线的 Mini 和宿主 apk 缓存，无需下载自举工具链。已有完整工具链镜像时直接使用，跳过前两条命令。

```sh
python3 -B tools/selfhost/packages.py --arch loongarch64 --ssh-only
python3 -B tools/selfhost/packages.py --arch loongarch64 --ssh-only --offline
cargo xtask --offline --config loongarch64-linux run --disk target/alpine --ssh
```

打包四架构试用包时，用 `--ssh-mirror target/selfhost-apk` 指向备齐四架构软件包的目录。解包后可运行 `python3 run.py loongarch64 --ssh-command 'uname -m'`。需安装 QEMU 和 LoongArch64 固件，或令 `GLENDA_EDK2` 指向包含 `loongarch64/QEMU_EFI.fd` 与 `loongarch64/QEMU_VARS.fd` 的目录。旧三架构归档仍按各自的验收摘要运行。

## 使用现成镜像

常用入口分三种。已有[独立试用包](#独立试用包)可直接执行 `python3 run.py aarch64 --ssh`。仓库内的 [ssh.py](../../tools/selfhost/ssh.py) 用 `--shell` 直接打开交互终端，`--command` 运行一条命令，省略两者才执行四次连接自检。使用[独立的大工作卷](../../tools/selfhost/README.md#独立启动大工作卷)时由 `run.py --ssh` 登录。正在自举时使用构建器 `--show-ssh` 输出的本次登录命令，避免重复挂载。

### 工作卷与终端回归

在已备齐三架构 Alpine 基线和签名软件包的环境中，以下命令使用全新的私有目录。设置 `IMAGE` 指向本次的通用启动盘目录，`REVISION` 填写该镜像的 40 位 Git 提交号。每个 `checkout.py` 进程只启动一台虚拟机。Dropbear 从本地镜像安装，OpenSSH 通过 Alpine 公网仓库安装。

```bash
set -euo pipefail
umask 077
OUT=$(mktemp -d)
mkdir "$OUT/cli" "$OUT/large"
declare -A sizes=([aarch64]=4 [riscv64]=6 [x86_64]=8)
for arch in aarch64 riscv64 x86_64; do
    for server in dropbear openssh; do
        opts=(--mirror target/selfhost-apk)
        if [[ $server == openssh ]]; then opts=(--openssh); fi
        for mode in terminal hangup binary; do
            flags=()
            if [[ $mode != binary ]]; then flags+=("--$mode"); fi
            python3 -B tests/ssh/checkout.py "$arch" --image "$IMAGE" "${opts[@]}" "${flags[@]}" \
                --output "$OUT/cli/$mode/$server/$arch" >"$OUT/cli/$mode-$server-$arch.log"
        done
    done
    python3 -B tests/selfhost/large_ssh.py "$arch" --size "${sizes[$arch]}" --image "$IMAGE" \
        --output "$OUT/large/$arch" >"$OUT/large/$arch.log"
done
python3 -B tests/ssh/cli_summary.py --cli "$OUT/cli" --large "$OUT/large" --image "$IMAGE" \
    --revision "$REVISION" --sizes aarch64=4 riscv64=6 x86_64=8
```

终端检查通过真实 PTY 读取 `tty`、架构和算术结果并核对退出码 23。挂断检查在客户端已进入原始模式后发送 SIGHUP，要求启动器退出 130 并还原宿主终端，删除临时工作层。中断的 SSH 会话本身保留失败状态。命令模式逐字节比对 65,537 字节的输入和输出、单独的标准错误以及退出码 37。

大卷回归可用 `--size 4`、`6` 或 `8`，对应 12、16、20 GiB 来宾内存。它只创建临时卷。五次引导依次核验离线安装及持久化、快照隔离、SIGTERM 后的授权撤销、退出时保护替换过的授权和下次登录时拒绝接管。每次关机均独立运行只读 e2fsck。

汇总时，`--sizes` 必须列出全部三种架构各一次，顺序不限。每种架构独立核对预期卷大小、内存、暂存记录和五份 fsck 日志。若三架构容量相同，可改用 `--size 4`、`--size 6` 或 `--size 8`。两种参数互斥，都不指定时仍按每卷 4 GiB 验收。

OpenSSH 默认使用官方仓库，保留旧报告格式。若改用[国内镜像](../../docs/implementation/alpine-mirrors.md)，须在运行和汇总时设置同一个 `GLENDA_ALPINE_MIRROR`，例如 `export GLENDA_ALPINE_MIRROR=tuna`。汇总按所选站核对每份 OpenSSH 报告中的 `repository` 完整地址。离线 Dropbear 报告不应含此字段。

### b7b50b5 的终端记录

镜像 `65c9cf30ad96` 上三种架构分别执行两种服务端和三种客户端场景，18 次均符合预期。主动挂断的六份报告如实保留失败状态，启动器退出 130，原始终端状态已恢复。另用 4 GiB 工作卷、12 GiB 来宾内存完成三组各五次启动。[受限摘要](../../docs/implementation/acceptance/b7b50b5aadeb/ssh.json)只记录受核验字段和摘要。旧版大卷报告缺少五份文件系统日志的哈希，回放器只为已固定整组摘要的历史记录保留兼容。原临时卷已删除。

```bash
set -euo pipefail
python3 -B tests/ssh/cli_summary.py --cli target/reports/ssh-cli36 \
    --large target/reports/large-ssh36 --image target/selfhost-dev/g36 \
    --revision b7b50b5aadebe64c69b9a794e846cd69b523bb31 |
    cmp - docs/implementation/acceptance/b7b50b5aadeb/ssh.json
```

后续扩容测试的一次 ARM64 启动在进入 shell 前退出 255。旧程序只保存了输出长度，无法据此判定原因。新版启动器只报告已识别的启动阶段及受限错误字段，保留原始 SSH 标准流的分离。

## 独立试用包

打包时可选 `--ssh-mirror`。需要已验收的批次、匹配的通用镜像和三套只读基线卷。以下示例使用本地 b7b50b5 批次，输出到新建的私有目录。使用其他批次时应同时替换批次和镜像路径。

```bash
set -eu
umask 077
out=$(mktemp -d)
export GLENDA_X86_HOST="$PWD/target/x86-host/usr"
python3 -B tools/alpine/bundle.py target/validation/ram36/target/reports/alpine/20261226T010810Z-i82c4P11 \
    --image target/selfhost-dev/ram36 --ssh-mirror target/selfhost-apk --output "$out"
cd "$out"
sha256sum -c *.tar.zst.sha256
mkdir trial
tar --zstd -C trial -xf *.tar.zst
cd trial/glenda-*
sha256sum -c SHA256SUMS
for a in aarch64 riscv64 x86_64; do
    python3 run.py "$a" --check
    rc=0
    printf 'input\n' | python3 run.py "$a" --ssh-command 'uname -m; cat; printf "err\n" >&2; exit 37' || rc=$?
    test "$rc" = 37
done
python3 run.py x86_64 --ssh
```

分发时先从可信渠道取得外层归档摘要，在解压前核对。请妥善保管归档，其中包含测试账户的密码散列。接收端无需仓库、工具链、完整镜像源或探针。宿主需具备对应架构的 QEMU、固件、Python 3.11+、OpenSSH 客户端和 ssh-keygen、debugfs 以及 e2fsck。以上 AMD64 环境变量适用于仓库本地的 QEMU，使用系统安装的 QEMU 时可省略。

`--ssh` 要求真实终端。登录后可用 `tty`、`uname -m`、`exit 0` 检查并退出。`--ssh-command` 单独使用即可，整条命令作为单个参数交给来宾 shell，无 PTY，标准输入、标准输出和标准错误直接传输，正常收尾后返回 SSH 的退出码。SSH 连接错误通常返回 255。省略两个选项仍启动原有串口，`--check` 只做原始介质检查，不启动来宾。不带 `--ssh-mirror` 构建的包不包含 SSH 功能。

每种架构只携带签名的 dropbear、dropbear-openrc、skalibs-libs、utmps-libs 四个 APK。启动器在私有临时目录复制并复核基线卷，仅往副本写入匹配摘要的 APK，回读并检查文件系统。来宾先执行 `apk verify`，成功后才执行 `apk --no-network add`。串口传输引导信息和临时公钥，用户命令走 SSH。宿主只在 127.0.0.1 上转发随机端口，通过一次性 known_hosts 严格核对来宾 Ed25519 主机密钥。每次运行都会新建密钥和可写卷，正常退出时清除来宾授权、主机密钥、客户端密钥及临时卷。强制杀死启动器或宿主掉电可能遗留临时文件。来宾登录为 root，仍有 QEMU 用户网络的对外访问能力。

### b7b50b5 试用包

[93 次启动](../../docs/implementation/three-isa.md#后续独立回归)使用的镜像 `79d2a107887e` 已封装为[私有归档](../../target/bundles/glenda-alpine-3.25.1-79d2a107887e.tar.zst)。[验收摘要](../../docs/implementation/acceptance/b7b50b5aadeb/trial.json)记录三架构从该归档解压后的测试。每种架构均验证 PID 1、写入及同步读回、二进制管道、单独的标准错误和退出码 37、交互式 PTY 退出 23、SIGHUP 退出 129。替换 GPT、破坏包摘要和重写摘要但保留无效包签名分别被拒绝。最后核对临时目录和子进程清理。

使用同一份归档在 Linux 中复验。输出目录须为新路径。该程序会在解析归档前核对传入的摘要。

```bash
export GLENDA_X86_HOST="$PWD/target/x86-host/usr"
python3 -B tests/ssh/trial.py target/bundles/glenda-alpine-3.25.1-79d2a107887e.tar.zst \
    --sha256 0cd123cf654d8375ac59178eabe3ac47ba2e5a4dd2094e732ae5cf322824420f \
    --output target/reports/trial36-repeat
```

### G31 复验范围

2026-12-25 使用 [3bd6eca 的三架构 Alpine 验收结果](../../docs/implementation/acceptance/3bd6eca3558d/main-public.json)封装镜像 `345575d3da40db22024c61d2049ffcde28dd65f6f8183a03a367153df0e58aa9`。该次私有归档的 SHA-256 为 `bd90ed52e063f4f4b22e80d44f547c98a59b1a9ad1aa396b8c7b9e09abd91711`。归档包含登录测试卷，仅供本地使用。仓库不发布归档、账户凭据或原始会话记录。

在全新解包目录中用三种架构分别检查常规串口启动、退出后原盘回读、SSH 二进制收发 1,024 字节及标准错误（退出 37）、SSH 伪终端（退出 23）。每种架构还分别验证启动器拒绝摘要不符的包和来宾拒绝摘要清单被同步改动但签名无效的 APK。两种拒绝均发生在用户命令执行之前，临时目录均清空。修改启动盘也遭到拒绝。另用仓库内的 `tools/selfhost/ssh.py` 对同一镜像逐架构核对 65,537 字节、标准错误、退出码 37 和停机后的 `e2fsck -fn`。这些检查独立于 Alpine 验收矩阵。

### G22 复验范围

G22 镜像 SHA-256 为 `37fec06b70fa5bad1d9059c4fe6608ab82c642fff34967aa588026d9d2dcff49`。本次私有 SSH 归档摘要为 `874a08154c077a7da1e4e4ea259aedc97797b22f5f1df18ef035ecc81442773d`，仅适用于该归档。解压后在 TCG 下分别运行 aarch64、riscv64 和 x86_64。三个目标都通过以下检查。

- 运行 `--check`，随后通过 `--ssh-command` 往返 1024 个随机字节，独立核对架构、标准错误和退出码 37。
- 以宿主 PTY 启动 `--ssh`，在来宾执行 `test -t 0 && test -t 1 && tty && uname -m && echo PTY-$((21+21))`，确认伪终端和计算结果，`exit 23` 返回 23。
- 仅在一次性解包副本中翻转 Dropbear APK 偏移 256 的一位，先确认启动器拒绝。再将该副本的包清单 SHA-256 改为损坏文件的摘要，确认来宾 apk 阶段失败。两次均返回 1，未执行请求的 SSH 命令。恢复包和清单后重新验证 SHA256SUMS。
- 每次运行使用独立的私有 TMPDIR，检查退出后目录为空，复核封存卷摘要。

另在 ARM64 上检查不带 SSH 的试用包，普通串口 shell 正常退出。原自托管 Dropbear 离线测试也通过四次连接和文件系统检查。本轮未重新运行在线 OpenSSH 服务端测试。上述试用包检查独立于系统验收。仓库根目录的 `python3 -B tests/ssh/test_client.py` 和 `python3 -B tests/ssh/test_bundle.py` 无需启动虚拟机。

## 仓库内的自托管测试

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

架构参数可替换为 riscv64 或 x86_64。省略 `--shell` 和 `--command` 时仅做自动检查。工具为 QEMU 分配随机端口，转发 `127.0.0.1` 到来宾 `10.0.2.15:2222`。客户端私钥只在宿主的临时目录内。来宾创建一次性主机密钥，宿主通过串口读取主机公钥并严格检查 known_hosts。服务端禁用密码认证和端口转发，登录账户为隔离来宾的 root。脚本拒绝接管已有的 /root/.ssh 目录。测试仅适用于私有试用卷，结束后删除授权和密钥，不更改原始根卷的登录策略。

自动测试在独立连接间传输 1024 个随机字节，核对架构、文件内容及退出码 37。随后检查合并日志和退出码 12，强制申请 PTY，验证标准输入、标准输出均为终端，执行 shell 计算并退出 23。正常关机后只读检查卷。在命令输出指定的目录中保留 report.json，可用 `--output` 选择新目录。主机上的本地单测单独检查输出流，不能代替来宾测试。

### 用仓库里的启动器执行单条命令

`--command` 直接运行一条 SSH 命令，不分配终端。命令字符串作为单个参数交给来宾 shell，支持管道和二进制输入。启动器把标准输入、标准输出和标准错误直接交给 SSH，正常关机和卷检查后返回 SSH 的退出码。退出码 255 也可能来自 SSH 连接错误。命令行可能被宿主的进程列表显示，请勿把密钥或密码写入参数。

```sh
set -eu
IMAGE=target/image/glenda-alpine/release/universal
status=0
printf 'input\n' | python3 -B tools/selfhost/ssh.py aarch64 --image "$IMAGE" \
  --server openssh --command 'uname -m && cat && echo log >&2 && exit 37' || status=$?
test "$status" = 37
python3 -B tools/selfhost/ssh.py riscv64 --image "$IMAGE" \
  --mirror target/selfhost-apk --command 'apk --version'
```

该模式跳过交互前的自动传输测试。指定 `--output` 可以在新目录保存 `report.json`。其中 `status` 表示启动、检查及清理流程，`remote_exit` 单独表示命令或交互 shell 的退出码。命令和标准流内容不会写入报告。

[二进制检查](checkout.py)分别用联网安装的 OpenSSH 与离线安装的 Dropbear 验证三个架构。使用提交 `3bd6eca3558dbdc89593c9bd4f3ceb9123732291` 的系统盘，SHA-256 为 `345575d3da40db22024c61d2049ffcde28dd65f6f8183a03a367153df0e58aa9`。六次均原样回传 65,537 字节随机数据，标准错误单独回传随机标记，退出码为 37。另用真实宿主伪终端连接三架构的 Dropbear，检查来宾 `tty`、shell 运算和退出码 23。九次均核对临时授权移除、卷清理与 `e2fsck -fn`，未观察到 ENOSYS。

```sh
out=$(mktemp -d)
for arch in aarch64 riscv64 x86_64; do
    python3 -B tests/ssh/checkout.py "$arch" --image "$IMAGE" --output "$out/$arch" --mirror target/selfhost-apk
    python3 -B tests/ssh/checkout.py "$arch" --image "$IMAGE" --output "$out/$arch-openssh" --openssh
done
```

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

## SFTP 文件传输

[OpenSSH SFTP 实测](sftp.md)覆盖外部子系统、二进制上传、改名、目录枚举和同盘重启后的下载。三架构均通过，使用 Alpine 的 `openssh-sftp-server` 软件包。测试在每次连接后移除临时授权，重启后清理传输文件。

### LoongArch64 的两种 OpenSSH 验证

使用 `openssh.py loongarch64` 时默认只运行来宾 apk 安装的原厂程序。Alpine 3.25 的 LoongArch64 `openssh-server 10.6_p2-r0` 在首次上传会话中成功执行 chroot，但未观察到设置 no_new_privs 和 seccomp_filter，原厂包未通过上述严格验收。[Alpine 构建配方](https://gitlab.alpinelinux.org/alpine/aports/-/blob/d482fb5012fb18484a979acbfe68dec5013fbed1/main/openssh/APKBUILD)沿用自动选择，[OpenSSH 10.6p2 的 configure.ac](https://github.com/openssh/openssh-portable/blob/V_10_6_P2/configure.ac) 缺少 LoongArch64 审计架构映射。

可额外构建同版上游 `sshd-auth`，仅在 configure 的 Linux 分支补上 AUDIT_ARCH_LOONGARCH64，并强制选择 seccomp_filter。使用 x86_64 Linux 宿主、Clang、LLD、LLVM 工具、make、已缓存的 LoongArch64 Alpine Mini 和[动态探针依赖](../alpine/probe/README.md)。构建脚本按上述配方固定 OpenSSH 源码 SHA-512，核对 APK 摘要及签名，记录构建参数、工具版本与产物摘要。缓存齐备后可用 `--offline` 复建。用 Clang 23.1.7 验证的产物摘要如下，其他工具链须独立审核产物并固定对应摘要。

```sh
set -eu
umask 077
export GLENDA_ALPINE_MIRROR=tuna
OUT=$(mktemp -d)
python3 -B tests/ssh/build_loongarch_auth.py --cache "$OUT/cache" --output "$OUT/auth"
AUTH="$OUT/auth/sshd-auth"
PIN=780147394467ecfb1f4165dba517a32232ce29642f816cbdf7732ea081b9faa1
python3 -B tests/ssh/openssh.py loongarch64 --image "$IMAGE" \
    --output "$OUT/openssh/loongarch64" --loongarch64-auth "$AUTH" "$PIN"
```

此模式保留 apk 安装的 sshd、sshd-session 和原有 sshd-auth。试验配置的 SshdAuthPath 仅指向独立的 /opt/openssh/sshd-auth。来宾核对两个认证程序的摘要，每条连接均须执行选定程序，所有权限分离检查照常执行。汇总保留 custom_auth_sha256 和 custom_auth_path，禁止把增强配置当作原厂结果回放。四架构运行和回放 `tests/apps/integration.py` 时都要显式传入 `--loongarch64 --loongarch64-auth "$AUTH" "$PIN"`。直接使用四架构 `summarize.py` 时传入 `--loongarch64 --loongarch64-auth-sha256 "$PIN"`。
