# Debian glibc GNU binutils 回归

使用已配置的 Debian 13 服务卷。每轮用单核 QEMU 启动两次诊断 shell，使用同一份私有临时盘。驱动验证源盘摘要、dpkg 状态、架构和预置 hello.deb。宿主需有 Python 3、GNU ar、e2fsprogs、gpgv、Debian 归档密钥环及对应架构的 QEMU 和固件，首次下载还需要 curl。

```sh
arch=aarch64
image=target/selfhost-dev/cmd40q12
out=target/reports/debian-binutils-$arch
python3 -Bu tests/debian/binutils.py "$arch" --disk target/debian/accepted/"$arch"/system.ext4 \
    --image "$image" --output "$out"
python3 -B tests/debian/binutils.py "$arch" --disk target/debian/accepted/"$arch"/system.ext4 \
    --image "$image" --output "$out" --replay
python3 -B -m unittest discover -s tests/debian
```

可选架构为 x86_64、aarch64、riscv64 和 loongarch64。前三者使用 Debian 13 trixie，LoongArch64 使用独立的 forky/testing 签名索引。输出目录必须是新路径。4 GiB 卷需要 10 GiB 来宾内存，应串行运行。临时盘所在目录为 0700，盘文件为 0600，结束后自动回收。输出目录为 0700，仅供本地复核。保留原盘、镜像、签名索引、包缓存和结果目录，勿发布原始记录或二进制。

默认缓存为 `target/debian/binutils/cache`，可用 `--dest DIR` 改为 `DIR/cache`。LoongArch64 使用该目录下的 `forky/`。建议指定制卷时的 `--dest`，使新包也来自同一索引。首次从 `https://deb.debian.org/debian` 获取欠缺文件，可用 `--mirror` 指定 HTTPS 镜像。缓存就绪后可加 `--offline`。复用制卷工具的 gpgv 验签、InRelease、Packages.xz 和逐包 SHA-256 校验，并核对源卷使用的版本、签名者和索引摘要。若发行索引已更新，需要保留制卷时的 InRelease 和对应架构压缩索引。来宾使用空源列表和本地包执行 apt-get，检查 dpkg 状态和版本，包的可信性由宿主验证。

首轮用 GNU Hello 的真实 glibc 可执行文件检查 readelf、file、nm、objdump、strings、size、c++filt 和 addr2line。用 objcopy 写入并读回自定义节，strip 后重新执行，elfedit 修改副本的 OS ABI。ld 将短数据文件打包成可重定位对象，ar 和 ranlib 建库后逐字节比较成员。复用 Alpine 脚本的 tools 项验证排序去重、带空格文件名、链接、归档恢复和差异。as 和 gprof 只检查版本。本项未做源代码编译、性能分析或完整工具链验证。

负例要求 readelf、objdump 和 ar 对普通文本文件返回 1，diff 对不同文件返回 1，grep 对非法正则和 tar 对错误归档返回 2，每项均须有诊断输出。第二轮再检查版本、归档、校验和并执行三个 ELF。每轮使用 e2fsck 只读核验并从盘读回六个产物。宿主将原始 hello 与已验签索引指定的 deb 内容比较，核对 ELF 机器类型、解释器、归档成员和两轮字节一致性。

`--replay` 始终离线，不启动来宾。它重新验证输入、命令与真实退出码、刷盘和环境回收、两次启动的盘摘要链、fsck 记录、串口校验和及读回产物。将结果副本的 `B/decorated` 替换为任意文本应得到 `guest digest decorated`，原始报告保持不变。报告本身需要保存在可信目录。
