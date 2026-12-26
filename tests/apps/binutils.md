# Alpine GNU binutils 与 C 工具链实测

[宿主驱动](binutils.py)每次为一个架构制作独立的 4 GiB 稀疏 ext4 卷。首次启动由来宾的 apk 验签、安装并执行[测试脚本](binutils.sh)。关机后以只读 e2fsck 检查卷，读回安装数据库、测试脚本、五个可执行文件和一个静态库。同一卷重启后重新执行产物、检查校验表，再次关机、检查文件系统并逐字节比较产物。临时卷及生成的登录夹具在驱动退出时删除。

## 准备与运行

先按 [selfhost 的准备说明](../../tools/selfhost/README.md) 准备三个架构的 Alpine v3.25 签名源、宿主 apk-tools 和 `target/selfhost-apk` 镜像。需要 GNU tar、fakeroot、可从 tar 导入的 mke2fs、debugfs、e2fsck、readelf、QEMU 和对应固件。来宾使用 1 个 vCPU。x86_64 和 riscv64 分配 8 GiB 内存，宿主至少可用 10 GiB。aarch64 分配 10 GiB，宿主至少可用 11 GiB。驱动检测启动前内存余量，最多等待五分钟。建议单次只运行一台虚拟机。

在仓库根目录执行以下命令。默认镜像摘要对应 driver39。验证其他镜像时显式传入可信的 `--image-sha256`。每次创建全新的输出目录，串口、引导参数和工具输出请保存在本地。

```sh
set -eu
image=target/selfhost-dev/driver39
out=target/reports/binutils-01
export GLENDA_ALPINE_MIRROR=tuna
for arch in x86_64 aarch64 riscv64; do
    taskset -c 29 python3 -B tests/apps/binutils.py "$arch" "$image" "$out/$arch"
done
```

驱动复用原始签名 main、community 索引和已有包。默认从官方 HTTPS 源补齐所缺的包，设置上面的环境变量可切换至 TUNA。源签名验证使用工具链固定的 Alpine Mini 公钥。补齐的闭包保留在 `target/apps-work/binutils-v325` 中，后续可加 `--offline` 禁止下载。来宾安装始终使用本地目录和 `--no-network`。重放需要保留相同的包缓存、基线输入、镜像和结果目录。

```sh
for arch in x86_64 aarch64 riscv64; do
    python3 -B tests/apps/binutils.py "$arch" "$image" "$out/$arch" --replay
done
```

重放会复验签名、摘要、架构、两次启动链、串口命令退出状态和文件系统检查，核对 GNU ar 成员名、ELF 机器标识及动态解释器。只读重放不会启动虚拟机。

## 范围

- 读取已验签的 binutils 包内实际 `usr/bin` 列表。当前 AMD64、ARM64 含 17 个程序，RV64 含 16 个，后者不提供 dwp。清单发生变化时要求显式更新测试。
- GCC 编译位置无关 C 对象，GNU as 汇编独立数据段，ld 合并可重定位对象，ar 与 ranlib 生成并读回静态库。测试 GCC 动态与静态链接、ld.bfd 直接指定 musl 解释器和启动对象，以及 TinyCC 编译后由 GCC 链接。
- 由 readelf、nm、addr2line、objdump、objcopy、strip、file、size、strings、c++filt、elfedit 处理真实产物。gprof 读取用当前程序符号地址生成的确定性调用记录，不作为耗时测量。提供 dwp 的架构另做分离 DWARF 打包。
- GNU coreutils、findutils、diffutils、grep、sed 和 tar 处理含空格的文件名、排序去重、校验、链接、归档还原及递归比较。负例检查非法汇编、缺失定义、非法 ELF、损坏归档、差异和错误正则的明确退出状态。

## driver39 实测

Alpine v3.25 的三个架构均完成双启动并通过离线重放，每个架构核验五个可执行文件及一个静态库，binutils 版本为 2.45.1-r1。aarch64 在 8 GiB 配置下出现 BOOT_ABORTED，改用 10 GiB 后通过。x86_64 首轮安装后曾因调整内存等待阈值重启宿主驱动，重启沿用同一私有卷并核对卷摘要。
