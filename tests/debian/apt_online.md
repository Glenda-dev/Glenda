# Debian 在线 APT 与重启

这项测试与 `check.py` 的本地 hello.deb 分开运行，使用一份已经配置好 apt、dpkg、sqv、系统 CA 和 Debian 归档密钥环的服务卷。四个平台使用各自的 Debian 主仓库架构。前三个架构使用 trixie，LoongArch64 使用 forky。测试要求原卷尚未安装 tree，软件源指向 https://deb.debian.org/debian。宿主需要常规 Debian 回归的依赖、gpgv、Debian 归档密钥环、GNU ar 和可用的 /tmp 空间。每轮只启动一台虚拟机。示例使用 512 MiB 卷和 3072 MiB 来宾内存。

```sh
set -eu
umask 077
IMAGE=target/image/glenda-alpine/release/universal
BASE=target/reports/apt-live-1
for arch in x86_64 aarch64 riscv64 loongarch64; do
    set -- "$arch" --disk "target/debian/portable/$arch/system.ext4" \
        --image "$IMAGE" --output "$BASE/$arch"
    python3 -Bu tests/debian/apt_online.py "$@"
    python3 -B tests/debian/apt_online.py "$@" --replay
done
```

每个输出目录首次运行前须不存在。宿主只读取原卷，在 /tmp 私有副本中用诊断 shell 运行两个阶段。首启确认 APT 尚无对应索引及 tree 缓存，执行 apt-get update。禁用翻译索引和 HTTPS 重定向，要求 TLS 对端证书及主机名校验。APT 保留仓库签名校验，sqv 再以归档密钥环验证 InRelease。apt-get --download-only install tree 按源中包名下载并验证依赖，随后 apt-get install tree 使用缓存中的已验证包。两个阶段均核对架构、包版本、dpkg --audit、可执行文件摘要、tree --version 及实际目录遍历。重启不再运行更新、下载或安装命令。每次关机后核对刷盘、环境回收、卷摘要和只读 e2fsck。

保管私有报告目录并单独固定 report.json 摘要。回放使用同一原卷、镜像和签名密钥环，无网络请求且不启动 QEMU。宿主 gpgv 验证保留的 InRelease，按签名正文核对未压缩 Packages 的长度和 SHA-256，随后核对 tree 包架构、版本、长度、摘要及归档中的 ELF。目录内的 Packages.xz 为宿主重压缩的来宾列表，验证的是签名覆盖的原始未压缩内容。保留的带标签命令、串口、启动记录和两次文件系统检查用于重建报告。回放不保留或挂载原始工作盘，不重新建立当时的 TLS 连接，也不代表未来仓库仍提供相同版本。
