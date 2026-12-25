# Alpine N1 专用卷的发布与故障恢复

[验收规范](../design/ALPINE_ACCEPTANCE_V1.md)要求中断和空间不足后重启，且不能发布损坏状态。[宿主卷管理器](../../tools/alpine/volumes.py)仅管理本轮测试目录下的 ext4 文件。它不改动系统根盘、固件引导顺序或全局配置。原厂 apk 仍可能在失败的候选卷内留下部分安装。这个机制不能保证任意可写盘上的包事务原子性，也不提供 N2 公网证据。

## 选择与发布

每个用例在仓库的 `target/` 下独占一个新建的 0700 目录。按 [N1 网络夹具](../../tests/alpine/network/README.md)准备受控镜像、动态探针、已验证的 `system.ext4` 和通用引导介质。运行器只在首次开机前配置候选盘，保留一份逐字节相同、独立 inode 的只读 `original.ext4`。宿主使用 GNU cp，支持时使用 reflink，随后核验 SHA-256。

唯一生效的选择器为 `active.json`，记录架构、源盘摘要、卷名和卷摘要。启动候选盘前先选中 `original.ext4`。单个试验最多发布一次，拒绝复用已有目录。宿主和运行器受信任，同一用户不得并发修改试验材料。只读权限与摘要用于发现意外改写，不防御恶意宿主。

1. 正常安装必须通过 [N1 运行器](../../tests/alpine/network/accept.py)的签名仓库、请求和抓包检查。原厂 apk 成功安装后，使用同一候选盘重新启动。重新执行 file 识别 BusyBox，核验目标解释器、两个包的版本、数据库和文件摘要，并要求重启验证无 DNS 或 HTTPS 流量。
2. 发布前确认两次启动使用同一介质，前一次关机后的卷摘要等于下一次开机前的摘要，最终卷仍与第二次关机记录一致。核对宿主只读回读的包数据库、串口和抓包摘要、原卷与基线，执行 `e2fsck -fn`。负例没有发布入口。
3. 把选中的卷设为 0400 并执行 fsync。独占创建同目录的 `active.pending`，写入完整记录后 fsync 文件和目录。通过 `os.replace` 一次切换到 `active.json`，再 fsync 目录。读取时只接受已提交的记录，检查卷名、文件类型、权限和摘要。缺失、损坏或不匹配均报错，不能从临时文件推断成功。
4. 替换前中断或宿主写满时，原选择器保持有效。替换后若最终目录同步失败，调用者收到错误，重启后须重新读取选择器。运行器不宣称已经回退。强制终止宿主进程可能留下可写的未选中候选盘，后续试验使用新目录。宿主单元测试覆盖替换前的进程终止与注入的写满错误，未模拟宿主硬件掉电。

## 故障证据

[故障运行器](../../tests/alpine/network/faults.py)先在 `attempt/` 注入故障，再用同一 `quarantine.ext4` 启动 `restart/`。从客体查询两个包、可执行文件、动态库和魔数库，保存数据库摘要以及程序退出码。隔离后保留候选盘并保存 `candidate.json`。随后按选择器核验并克隆当前卷，以独立可写的 `checkout.ext4` 启动 `last-good/`，复核原数据库、包和文件均未改变，并确认填充文件不存在。最终 `failure.json` 串联三次启动的介质、卷、串口、抓包和返回码。若后续验证失败，单有候选记录不能计为恢复通过。

| 用例 | 检查与判读 |
| --- | --- |
| interruption | 在受控 TLS 传输 libmagic 的过程中停止 QEMU。核验部分发送、包身份和进程退出，检查同盘重启后包状态未变。该用例只覆盖下载阶段。 |
| dependency | 先在客体写入 210 MiB，要求 libmagic 解包实际出现 ENOSPC。保留失败后的安装状态。即使 fsck 成功，也可能出现 apk 退出 1、仅 file 登记安装、file 执行退出 127。此时 `unchanged=false`，只能判定隔离和恢复结果。 |
| saturated | 写至客体文件系统明确返回 ENOSPC，再检查 apk 报错和同盘重启后的包状态未变。 |
| wrong、bad-index、bad-package | 分别检查主机名不匹配、索引和软件包签名失败，均保持原选择器。 |

按以下方式使用各自的新目录复测。宿主单元测试不计入客体启动次数。

```sh
set -eu
python3 tests/alpine/test_volumes.py -v
out=$(mktemp -d target/volumes-XXXXXXXX)
for arch in aarch64 riscv64
do
    python3 tests/alpine/network/accept.py "$arch" "$out/$arch-n1" --offline
    for case in interruption dependency saturated
    do
        python3 tests/alpine/network/faults.py "$arch" "$case" "$out/$arch-$case" --offline
    done
done
```
