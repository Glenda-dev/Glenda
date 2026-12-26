# Debian 13 根卷

从 Debian trixie main 的签名发行索引和原版二进制包制作 256 MiB ext4 系统卷。整个过程不需要宿主 root 或挂载。默认只提取目标架构文件，适合在其他架构上准备启动诊断卷。完整配置需要同架构宿主。

## 依赖与运行

使用 Python 3.11 或更新版本、Bash、curl、gpgv、debian-archive-keyring、GNU ar 和 tar、bsdtar、fakeroot，以及支持从 tar 导入的 mke2fs、debugfs 和 e2fsck。完整配置还需要 unshare、chroot、可用的非特权用户命名空间及宿主 fakeroot 的共享库。使用可信且能运行该共享库的原生宿主。脚本仅在配置阶段执行已验签包中的维护脚本。

```sh
for arch in x86_64 aarch64 riscv64; do
    python3 -B tools/debian/prepare.py "$arch"
done
python3 -B tools/debian/prepare.py x86_64 --configure --output target/debian/services
```

默认从 Debian HTTPS 源下载。可用 `--mirror` 指定镜像根 URL，`--dest` 选择独立工作目录，`--output` 单独指定产物父目录。目标架构目录存在时拒绝覆盖。已缓存的 InRelease 决定使用的快照，更新时请另选工作目录。用相同参数加 `--download-only` 可先验签并下载，用 `--offline` 从已有缓存重新核验并生成。非默认 fakeroot 安装可通过 `--fakeroot-lib` 指向与宿主 fakeroot 匹配、可在 Debian 13 中加载的共享库。

## 验证与边界

按 [Debian 归档认证流程](https://manpages.debian.org/trixie/apt/apt-secure.8.en.html)，先用宿主 Debian 归档密钥环验证 InRelease，再分别核验 Packages.xz 和包文件的大小及 SHA-256。提取 essential、required 和所选工具的依赖，解析器只选择可用的依赖名称和提供者。与 [debootstrap 的分阶段做法](https://manpages.debian.org/trixie/debootstrap/debootstrap.8.en.html) 类似，未配置卷没有完整 dpkg 数据库，不能用于验证包管理和服务启动。

配置卷在 rootless chroot 中执行 dpkg 解包，只在初次解包时容许循环依赖。随后正常配置，要求 dpkg --audit 为空、apt-get check 成功，逐个比对已安装包及版本。配置期间 policy-rc.d 阻止服务自启。包含 cron 和 dropbear-bin，不配置 SSH 密钥。另保留未安装的 /var/cache/glenda/hello.deb 用于离线安装测试。账户默认锁定，仅在单独测试副本设置登录夹具。两种卷均使用发行版 /sbin/init 和 ttyS0 getty，配置回环接口和 QEMU 用户网络 DNS 10.0.2.3。联网测试需由来宾另行配置网卡。为控制体积省略手册和翻译文件。

每个架构输出只读 system.ext4 及 system/ 下的 manifest.json、InRelease、packages.json、files.jsonl、stage.log 和 fsck.log。文件清单记录源包路径匹配关系、权限、所有者、内容摘要或链接目标。维护脚本和制卷器新建的路径可没有来源包。manifest 包含卷初始摘要和配置卷 hello 夹具来源。卷 UUID、时间戳等会使重复构建的摘要变化。发布前运行 e2fsck -fn 并读回关键 ELF 核验目标机器及字节。启动测试请复制系统卷，避免改动验签后的基准产物。

## 在 Glenda 中配置异构卷

当宿主与目标架构不同时，可把签名包、已提取的工具和禁止服务自启的 policy-rc.d 放在默认 4 GiB 的稀疏卷中。以可直接进入 /bin/sh 的诊断镜像为例，以下命令在私有副本上运行原版 dpkg 和 apt-get。原始包和展开文件一起存放需要比常规启动卷更大的空间。

```sh
arch=aarch64
python3 -B tools/debian/prepare.py "$arch" --guest --output target/debian/services
image=target/validation/net40/target/image/glenda-alpine/release/universal
taskset -c 29 python3 -B tools/debian/guest.py target/debian/services/"$arch"/system.ext4 "$image" target/debian/trial-"$arch"
```

guest.py 使用一个 vCPU。4 GiB 卷下 aarch64 分配 10 GiB，其他架构分配 8 GiB。支持中等容量的镜像可在 prepare.py 的 --guest 模式另选 --size-mib 512、1024 或 2048，分别分配 3072、4096 或 8192 MiB 来宾内存。使用独立输出目录保留原卷。制卷清单标记 size_mib，来宾成功配置后另记 ram_mib。旧版无容量字段的 --guest 卷按 4096 MiB 处理，始终核对文件实际容量。记录每个阶段的输出、退出码及串口日志。即使解包失败也继续收集配置和审计诊断。失败时 working.ext4 仅供诊断，不能当作已配置根卷；成功需要每阶段退出零、关机、只读 fsck 及实际 dpkg 数据库与原始签名包版本一致。

离线单元测试可执行 `python3 -B tools/debian/test_prepare.py`。

若解包成功而配置失败，保留原工作卷和对应的 vm 目录后，可用新镜像重试配置。重试会核对上次启动的原卷摘要、退出状态、串口摘要、解包退出码、工作卷摘要，重新运行 e2fsck，再单独复制一份继续。成功后目录包含 system.ext4 及 system/manifest.json，source-files.jsonl 描述解包前基准文件，配置后状态以实际 dpkg 数据库为准。

```sh
taskset -c 29 python3 -B tools/debian/guest.py target/debian/services/aarch64/system.ext4 "$new_image" target/debian/second-aarch64 --resume target/debian/trial-aarch64
```

省略手册会在 bash 的安装脚本中看到 update-alternatives 找不到 bash-builtins.7.gz 的提示。宿主原生配置也有同样提示，验收要求最终 dpkg 命令成功、包数据库完整且审计为空。

## 非正常关机的恢复复测

若已成功完成解包，后续配置出现块设备错误并导致刷新失败、非正常退出，使用 `--recover` 代替 `--resume`。该模式额外要求事故日志与 ext4 needs_recovery 标志匹配。先执行只读 e2fsck -fn，保留原盘，在新的私有副本启动 Glenda，由其自身执行日志处理。关闭后验证 JOURNAL、MOUNT、FLUSH、退出状态、实际软件包与版本、空审计、apt-get check、只读 fsck 和 needs_recovery 标志清除情况。不对原盘执行写修复。若未记录实际回放的事务数量，只报告日志处理成功。

## 离线重放

`replay.py` 使用与 `guest.py` 相同的三个路径参数。保留签名索引、原包缓存、初始卷和原启动镜像，以及完整的试验目录。曾经续跑或恢复的试验还需要原先的工作卷和对应日志，重放时传入相同的 `--resume` 或 `--recover`。自定义缓存目录用 `--dest` 指定。

```sh
arch=x86_64
python3 -B tools/debian/prepare.py "$arch" --guest --size-mib 512 --output target/debian/small
source=target/debian/small/$arch/system.ext4
image=target/image/glenda-alpine/release/universal
out=target/debian/first-$arch
python3 -B tools/debian/guest.py "$source" "$image" "$out"
python3 -B tools/debian/replay.py "$source" "$image" "$out"
```

重放不启动虚拟机。它重新核对归档签名、包摘要、镜像和根卷来源，从串口命令边界复核退出码与关机刷新，再读回软件包状态、版本和 hello 测试包，复查 ext4。使用 `--disk` 时传入已配置目录或其中的 system.ext4。若目录下按架构各有一份完整产物，也可以传入它们的公共父目录。

新制备的来宾配置卷在清单中记录 `ssh_template=absent-v1`。工具先核实初始卷不存在 `/root/.ssh`。Debian 的 systemd 在配置时可能通过 provision.conf 创建此目录。配置全部成功后，仅对非符号链接、root 所有的目录调用 `rmdir`，由它原子检查目录为空。文件、链接、非空或异常所有者都会使制备失败。重放会校验此次命令的次序、退出码和初始、最终两份卷的目录状态。此前未记录该字段的卷沿用旧版重放校验，不能据此认定可用于 SSH 注入。

## LoongArch64 的独立 testing 卷

Debian 13.8 trixie 的签名架构表不含 loong64。仅用显式的 `loongarch64` 选择 Debian forky/testing，清单带 `suite=forky`，来宾版本文件预期为 `forky/sid`。原三架构继续使用 trixie 和原缓存。testing 的 InRelease、按 SHA-256 定位的索引和全部包保存在 `cache/forky/`。联网时检查 Valid-Until，过期后请选择新的工作目录。离线重验允许历史快照，仍验证归档签名和全部摘要。

```sh
python3 -B tools/debian/prepare.py loongarch64 --guest --size-mib 512
src=target/debian/loongarch64/system.ext4
out=target/debian/services/loongarch64
python3 -B tools/debian/guest.py "$src" "$image" "$out"
python3 -B tools/debian/replay.py "$src" "$image" "$out"
```

`image` 指向含 LoongArch64 的启动镜像目录。512 MiB 卷使用 3072 MiB 来宾内存。
