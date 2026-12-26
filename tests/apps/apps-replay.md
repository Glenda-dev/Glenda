# 七项应用的安装与重启回放

[本次摘要](apps-b7b50b5.json)对应 `b7b50b5aadebe64c69b9a794e846cd69b523bb31` 和 Alpine 3.25.1。ARM64、RV64、AMD64 各在一个独立卷上安装后重启。每架构首次执行 53 条带退出标记的命令，重启后执行 26 条，共 237 条，另各次发送 `exit 0`。七项应用在两个阶段均通过，无安装重试。

- jq 求和为 11，最大项为 b。Lua 5.5 从同一文件求和得到 11。
- bzip2 完整性检查通过，解压内容与源数据相同。SQLite 提交后回滚删除，查询得到两行、总数 11，完整性检查返回 `ok`。
- Git 从 HEAD 读回相同数据，`git fsck --full` 成功。curl 和 wget 分别通过 HTTPS 获取的索引都与来宾 apk 验签的索引摘要相同。

## 只读复核

在原仓库根目录运行，需要保留本次私有记录、对应路径的镜像与系统卷、探针、Git 提交及 e2fsprogs。回放不启动虚拟机，也不访问在线仓库。

```bash
set -euo pipefail
python3 -B tests/apps/test_app_summary.py
python3 -B tests/apps/app_summary.py target/apps-work/apps36 \
    --image target/selfhost-dev/g36 \
    --revision b7b50b5aadebe64c69b9a794e846cd69b523bb31 |
    cmp - tests/apps/apps-b7b50b5.json
```

[回放器](app_summary.py)核对指定提交中的 [run.py](run.py) 与当前命令模型，逐条比较输入、串口回显、带标签的退出码和命令记录。按启动顺序衔接初始卷、安装后卷与重启后卷的摘要，并核对实际启动盘、引导清单和基线卷。每次启动的文件系统检查均核对当时的日志。最终卷另运行 `e2fsck -fn`，用只读 debugfs 核对安装数据库、21 个动态 ELF 的架构、解释器与摘要，以及源数据、压缩内容和下载文件。

同一卷在两次启动之间继续使用。安装后的中间状态只保留当时的摘要与日志，无法独立重读。提交号用于检查命令模型，镜像身份由单独的 SHA-256 绑定。新运行的索引、版本、卷和串口摘要可能变化，不能用本次摘要验收另一批次。完整日志和卷仅在本地保留。
