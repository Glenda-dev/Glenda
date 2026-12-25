# GNU tar 和 pigz 的跨重启恢复

[脱敏结果](archive_results.json) 使用 G30 统一介质，产品源码为 `54a164109338492aacc97c70a28ff3bec5aabdc7`。每种架构使用新的 256 MiB 根卷副本和一台 2 GiB 单 vCPU 虚拟机。来宾通过 Alpine 3.25 main 的 HTTPS 源校验官方签名索引并安装 tar 和 pigz。原始串口、启动参数、文件系统日志和测试归档只保存在私有输出目录。

GNU tar 收集 2 MiB 确定性二进制数据、一个硬链接、一个相对符号链接、一个带空格的中文文件名和一个空目录。输入数据由 2048 个不同的 1 KiB 分块构成，每块将序号的 SHA-256 摘要重复 32 次，便于精确复验。压缩执行 `pigz -n -p 2`。回放检查只在这条命令的串口区间统计 CLONE_THREAD 成功返回的不同 TID，包含辅助线程。单 vCPU 上验证线程协作，不据此判断多核加速或通用压缩率。

首启校验正常 gzip 文件并要求 pigz 拒绝仅保留前 1024 字节的截断副本。随后删除原件和未压缩 tar，正常同步并退出。重启必须接续同一卷，并从 gzip 重新解包。来宾核对 SHA-256、权限 0640、固定时间戳、硬链接的 inode 和链接数、符号链接的相对目标、中文文件及空目录。宿主对两次关机后的卷分别执行 e2fsck -fn，并用 debugfs 比较两份归档和恢复后的二进制内容。回放器用 Python gzip 和 tarfile 在内存内解析副本，避免在宿主解包。

## 运行

需要与 tests/apps/run.py 相同的 Alpine 基础卷、动态探针、固件和网络环境。指定含 glenda.img 和 boot.index 的统一介质目录。下例使用采样版本。验证其他版本时同时替换目录和来自可信构建记录的 SHA-256，运行与汇总使用同一摘要。两个入口省略参数时均使用下例摘要。

```sh
set -eu
umask 077
image=target/selfhost-dev/g30
expected=4e52e4ba06598d489e35ff44ded21d07851183f0efa18f2ce8463c47a9c2f697
out=$(mktemp -d /tmp/glenda-archive.XXXXXXXX)
for arch in aarch64 riscv64 x86_64
do
  python3 -B tests/apps/archive.py "$arch" "$image" "$out/$arch" --image-sha256 "$expected"
done
python3 -B tests/apps/archive_summary.py "$out" --image-sha256 "$expected" >"$out/summary.json"
printf '%s\n' "$out"
```

重新运行最后的汇总命令可从私有记录复核架构、介质、签名索引、安装版本、两次启动的层摘要、命令与返回值、线程创建、关机标志、卷检查日志和归档成员。原根卷不修改，临时写层随单架构脚本结束而清理。原始卷的离线检查只能在实跑时执行。汇总中的 image 记录实测产品摘要。采样版的单架构报告尚未冗余记录介质和清单摘要，回放时直接核对两份启动记录。新报告额外记录这两项。软件源会更新，跨轮写层摘要也可能变化。

## G30 实测

aarch64、riscv64 和 x86_64 各完成两次引导。GNU tar 1.35-r5 和 pigz 2.8-r1 在三个平台生成完全相同的 77,609 字节 gzip 归档。每次压缩记录到三个新线程，截断测试退出码均为 1。六次 e2fsck 均成功。索引更新遇到临时 TLS 错误，复用既有 apk_online 重试，三个架构分别尝试 2、3、2 次，未关闭 TLS 或包签名验证。
