# RV64 和 ARM64 的 Alpine 启动与验收

当前三架构结果见[RV64、ARM64 与 AMD64 验收](three-isa.md)，包含同一批 63 次主验收和 30 次补充启动。下文保留较早的双架构基线及其证据。

[验收规范](../design/ALPINE_ACCEPTANCE_V1.md)以每个 ISA 独立判定。两台 QEMU virt 共用只读的 GPT 启动盘，各自使用一份原生 ext4 根卷。固件选择本机 EFI 应用，由它在同一批 FatELF 中选择切片。两个系统都从 Glenda 高地址内核进入 Linux Persona，运行发行版动态 ELF。宿主控制串口、磁盘生命周期和网络夹具。不会让宿主 Linux 或 QEMU 用户态仿真执行验收命令。

## 本轮结果

2026-12-25 UTC，[主矩阵](alpine-results.json)在 QEMU 11.2.0 TCG virt 上完成。每个架构的 A1、A2、A3、B1、B2、N1 和 N2 均独立通过。每份根卷核对 39 个发行文件和链接。独立审核再次验证了保留的发行签名、仓库索引和实际下载的软件包。

| 观察点 | ARM64 | RV64 |
| --- | --- | --- |
| A 阶段 PID 1 与首个调用号 | /bin/sh，96 | /bin/sh，96 |
| A 阶段写时复制故障计数 | 205 | 214 |
| 前台退出与后台终止的 wait 结果 | 37、143 | 37、143 |
| B 阶段 PID 1 与 OpenRC 四个阶段的退出状态 | /sbin/init，均为 0 | /sbin/init，均为 0 |
| 普通用户和 root 的会话 ID | 399、407 | 399、407 |
| crond 初始、启动和重启后的 PID | 392、489、552 | 392、489、552 |
| N1 新安装且重启后核验的包 | file、libmagic，均为 5.48-r0 | file、libmagic，均为 5.48-r0 |
| N2 公网安装且重启后执行 | openssl 3.5.10-r0 | openssl 3.5.10-r0 |
| 无路由、连接超时的 errno 与恢复连接的 SYN 重传次数 | 101、110、1 次 | 101、110、1 次 |
| [记录的调用号数与返回数](alpine-syscalls.md) | 97、271,080 | 99、269,618 |

两种架构都拒绝了缺盘启动和三类损坏的网络输入。依赖解包中途耗尽空间的 apk 退出值为 1，已满卷为 3，传输中断直接切断虚拟机。三类候选均未发布。中途耗尽空间的候选被部分修改，重新引导该卷和核验上一份可用卷是两个单独的检查。

同一批的 [20 次补充启动](alpine-supplement.json)也通过了独立审核，公开文件的 SHA-256 为 `6255dcb2e982e024d95cba294ec99f91989244cd7600735d07b3e5ac949a6eda`。[本地试用包](../../target/bundles/glenda-alpine-3.25.1-baec4ef62d3b.tar.zst)包含两份公开报告、同一启动盘、两份初始根卷和启动器。压缩包 SHA-256 为 `77b1c9382178ead061656cb3a04b3dafe1c61be10ee2399a7185b54bb603c3f4`。实际解包后，分别用两种架构启动，核对 QEMU 参数、PID 1、Alpine 版本、写入读回、关机及私有写层回收。另用改动的启动盘确认摘要不符时拒绝启动。原始卷内有测试账户的口令哈希，试用包只供本地测试。[运行说明](../../target/bundles/glenda-alpine-3.25.1-baec4ef62d3b/README.md)列出固件目录和使用方式。

## 从源码运行

在仓库根目录执行。需要 [README 中的工具](../../README.md#host-setup)。首次运行会解析构建依赖和认证夹具。完整测试需要能够创建非特权网络命名空间，公网用例需要能够连接 Alpine CDN。

```sh
tests/alpine/verify.sh
```

缓存齐全后可用 `tests/alpine/verify.sh --offline`。脚本仍传入 `--live`，N2 始终使用真实公网。下面的命令单独运行主矩阵，去掉 `--live` 只会得到不完整报告。

```sh
CARGO_NET_OFFLINE=true cargo xtask --offline media riscv64-alpine aarch64-alpine --test --disk target/alpine --live
```

[运行器](../../tests/alpine/accept.py)从 GPT 和 FAT32 ESP 读回两个 UEFI 文件、内核和全部模块，将切片与各自 ELF 逐字节比对。每次启动均核对签名目录、24 个句柄、绑定摘要和 27 条连接。每架构 7 个独立任务共 21 次启动，双架构合计 42 次。任一缺项、未完成、来源变化、审核失败或公网受阻均不能取得完整通过。

| 每个架构的任务 | 启动数 | 验证内容 |
| --- | ---: | --- |
| [system](../../tests/alpine/system.py) | 3 | A1–A3 交互 shell 和持久写，B1–B2 同盘重启 init、登录和服务，另一次拔掉唯一根盘 |
| [N1](../../tests/alpine/network/accept.py) | 5 | 签名安装和同盘重启，错误主机名、篡改索引和篡改包三个独立反例 |
| [N2](../../tests/alpine/wire/accept.py) | 2 | 真实公网安装、验证、执行与同盘重启 |
| [recovery](../../tests/alpine/recovery.py) | 2 | JBD2 提交屏障后、回写原块前断电，再启动回放 |
| [interruption、dependency、saturated](../../tests/alpine/network/faults.py) | 9 | 各自中断下载、依赖解包时耗尽空间、卷已满。每项分别启动候选卷、重启候选卷和核对最后已知可用卷 |

完整脚本另跑 20 次启动。每个架构各测浮点和信号现场、地址空间和权限、向量 I/O 三次，修改目录、VFS 绑定和设备权限三次，改变卷容量和破坏超级块两次，另用两次启动验证同步返回后的强制断电和重启。修改启动盘的反例均派生自原盘，要求出现且只出现指定的拒绝原因。补充运行单独计数。

## 输入与信任边界

- [rootfs.py](../../tools/alpine/rootfs.py)对照 [Alpine 官方发行材料](https://alpinelinux.org/downloads/)核验 Mini 3.25.1 的字节数、冻结摘要、校验文件、分离签名和固定的[发行公钥](https://alpinelinux.org/keys/ncopa.asc)指纹。保存原档和签名，独立读回 BusyBox、musl、apk、数据库与证书。`base.ext4` 是 256 MiB 只读 Mini 基线，供诊断和宿主试验使用。
- [prepare_base.py](../../tools/alpine/prepare_base.py)利用 Arch 密钥环验签的宿主 apk，使用 Mini 自带密钥验证 v3.25 仓库索引与基础包。安装时禁用网络、脚本和提交钩子，在 fakeroot 下保留属主、权限、链接和属性。完整系统 `system.ext4` 含 27 个已登记包，包括 alpine-base、OpenRC 和 busybox-openrc。卷从偏移零起始，块长 4096 字节，使用带日志的 ext4。卷 UUID、特性、初始摘要、配置差异、版本及认证记录见各自的 `target/alpine/<arch>/system/`。
- [fixtures.py](../../tools/alpine/fixtures.py)统一准备并检查只读基线。它还为每个架构预检 N1 的签名索引、`file` 和 `libmagic`，以便离线验收在开机前发现缺包。预检删除临时镜像与密钥，每次实际验收重新生成测试证书。[动态探针](../../tests/alpine/probe/README.md)链接目标发行版的 musl。制作过程中只交叉编译和检查目标文件。配置和探针只在首启前注入私有副本，重启之间不会重建卷、写入哨兵或修订包数据库。
- 每轮验收都从签名输入重建文件清单并通过 debugfs 检查只读根盘。每架构 39 项，包括 BusyBox、动态加载器、apk、OpenRC、启用的服务脚本、执行链接及 runlevel 链接。核对来源、权限、属主、内容、链接目标和目标摘要。可用 `python3 -B tools/alpine/prepare_base.py aarch64 --audit target/aarch64-audit.json` 单独复核，输出文件必须尚不存在。
- 固定基础包和测试镜像使用已审核的字节。滚动仓库更换索引后，只有原版签名材料的缓存才能原样复现这套输入。摘要不符会中止。N2 在来宾内实时下载索引和包，版本以本轮记录为准。
- 所有测试卷均为专用副本。登录密码由准备过程随机生成，保存在权限 0600 的 `system/credentials.json`。输入日志隐去密码，检测到终端回显密码时丢弃该串口原文并使试验失败。原始日志、抓包和写层仍按私有材料管理。

## 系统与卷

A 阶段以 `/bin/sh` 作为 PID 1。记录实际加载的 musl、ELF 入口、辅助向量、首个系统调用及 TLS，并从串口核对 `/proc/self` 和三个标准描述符。每次运行生成新令牌，经过管道、重定向和追加再回读。前台退出值应为 37。后台进程进入阻塞睡眠后收到 TERM，wait 应返回 143。探针补测共享偏移、短读写、EOF、信号中断、rt_sigreturn、fork 和写时复制。它在卷中建立硬链接、空洞、扩展属性及原子替换，记录 inode 和实际分配，再刷新文件与目录。

A 阶段由来宾自行写入 `/etc/glenda.boot` 的 `init` 行，执行 sync 并退出。B 阶段从同一盘启动未替换的 `/sbin/init`。核对 sysinit、boot、default 与 shutdown 的真实子进程和退出状态，检查挂载表、启动项及错误输出。普通用户和 root 均经 getty 与 login 取得各自会话，检查前台进程组、终端属性、回显、Ctrl-C 返回 130 和 shadow 权限。管理员通过 rc-service 查询、停止、启动、重启 crond 并检查旧进程退出和新 PID。再次验证令牌、链接、inode、空洞和扩展属性。各阶段都要求监督者回收和只读文件系统检查成功。

[配置明细](../../tests/guestbase/README.md)列出了串口、fstab、runlevel 链接和硬件服务省略理由。保留官方 init、OpenRC 和服务脚本。清空预置的 Linux 模块请求，modules 服务本身仍需正常执行。`/proc`、`/sys`、`/dev`、`/dev/pts` 和 `/run` 使用[来宾视图与挂载状态](views.md)。当前是单根、单机、固定设备配置。

开发中一次 ARM64 登录暴露了串口时序问题。原厂 login 先显示提示，再关闭 ECHO。原运行器收到提示便发送口令，导致终端回显。该次记录被拒绝，含回显的串口原文已丢弃。[串口运行器](../../tests/alpine/console.py)现在等待同一 login 进程和任务槽关闭标准输入的回显、终端设置调用成功返回、进程阻塞于 read 这三个事件，才会向串口发送口令。事件 1014 仅记录文件描述符、进程号和 ECHO 位。自首次发送口令起，串口新增内容留在内存，通过回显检查后才可写盘。[离线复核](../../tests/alpine/system.py)按发送位置检查每次输入前的独立记录。

修正后在单架构镜像上各做了 10 次连续登录，普通用户和 root 各 5 次，均通过，退出后卷检查正常。这 20 次会话单独统计。主矩阵在公共启动盘上重新验证每个架构的两次登录。

缺盘要求在根授权之前报告设备缺失，归还原代次的 VM 租约并明确拒绝启动。断电回放试验用匹配的未剥离内核符号在 `glenda_committed` 处停机，核对已发布事务、提交块和未改写的原块，再强制终止 QEMU。另一个[挂载同步试验](../../tests/alpine/mounted.py)在 sync 已成功返回时断电，此时日志应为空，磁盘保留恢复位。两类试验均要求同盘重启可读回新数据，最终通过 `e2fsck -fn`。详见[日志顺序和基准](journal-performance.md)。

## 网络与失败发布

N1 使用独立网络命名空间中的受控 DNS 和 HTTPS 服务。由目标 musl 发起查询，覆盖截断后 TCP 回退、NXDOMAIN、超时及受控解析器的缓存命中与过期。验证环回、网卡、邻居和路由、UDP 与 TCP。检查实际下载请求、签名、包数据库和可执行文件，并在重启后离线核验 `file` 与其新依赖 `libmagic`。分别拒绝主机名不匹配的证书、损坏签名的索引和包。[夹具说明](../../tests/alpine/network/README.md)描述了独立 CA 和证据格式。

N2 不使用 N1 的 CA 或镜像。来宾经 virtio-net、帧中继和 QEMU 用户网络访问 `cdn.alpinelinux.org`，从空缓存和未安装 openssl 的根开始。实际测试移除默认路由、丢弃指定连接的所有 SYN 以及恢复另一个连接的首包丢失，核对返回 -101、-110 和真实重传。两侧抓包与命令时间段关联。使用 main 和 community，执行 apk update、验证索引、安装并另行获取 openssl 包验签。核对 UTC、TLS 证书链和主机名，比较磁盘 ELF 与包内 ELF，并在重启后重新运行。详见[外网测试](../../tests/alpine/wire/README.md)。

[发布规则](volume-publication.md)使用宿主管理的受控卷选择器。失败候选在隔离下重新引导，才检查其数据库和残留文件。磁盘耗尽时原厂 apk 可能已部分修改候选卷。拒绝发布和核验最后已知可用卷是两个独立步骤，这项保证仅适用于该管理器控制的卷。

N2 的 `artifacts/` 在清理写层后仍保留两个签名索引和实际 APK。来宾对三份文件验签，分别在安装和重启后计算摘要。独立复核时使用 [已认证的宿主 apk](../../tests/alpine/wire/authenticate.py) 和 Mini 中的密钥再次验签，限制为本地仓库，并按两个保留索引重新选择相同版本的包。只在临时目录处理副本。

## 复核记录

完整脚本在 `target/reports/alpine/<时间戳与随机后缀>/` 建立独立批次。主矩阵原始记录保存在 `main/`。单独使用 xtask 时，主矩阵直接写入带时间戳的目录。`acceptance.json` 关联当前提交、工作树摘要、产品、每个任务的报告和证据树摘要。`product.json` 含 UEFI、固件、预设、服务映像和绑定。每次开机保留启动命令、输入、串口、出口状态和前后卷摘要。正常现场自动清理测试写层和临时 TLS 私钥。`--keep-layers` 仅供单独运行 `accept.py` 时私下诊断。

本轮原始证据仅在测试主机保留。主验收从 04:38:18 UTC 运行至 04:47:24 UTC。以下值对应本次运行，重跑时应另记新摘要。

```sh
batch=target/reports/alpine/20261225T043729Z-U35EcCke
run=$batch/main
expected_sha256=1a513b1565eadcc152606ab881f64d065e7f53390cb7ad148cae2f131047c227
public_sha256=cf936ed5c6584557ae3aa4b9e7eacd7b1006791f16314735982592103856411c
```

40 次进入用户空间的开机均通过根拥有的 `/etc/glenda.trace` 开启完整系统调用跟踪。审核器按串口原文统计调用、返回和缺失项，核对首个调用，要求两个缺盘场景均未进入用户态。`main-public.json` 中每个架构的 `syscall_counts` 按调用号分别给出总返回数和 errno 范围的返回数，见[调用明细](alpine-syscalls.md)。A 和 B 阶段各自读取挂载表。对可能重复回显的终端输入，按发送位置、子进程实际装入事件和带随机标识的退出码定位输出。空间耗尽检查只使用 apk 自身返回的诊断。

用独立可信渠道记录的 `acceptance.json` 摘要复核。`audit.py` 只读原始目录，输出文件必须是目录外的新文件。原始证据能发现文件变化，不能抵御具备全部宿主权限的伪造者。完整脚本自动开启 `--authenticate`。移除此选项可在缺少宿主 apk 缓存时检查记录间一致性，返回的 `offline_signature_recheck` 为 false。

```sh
python3 -B tests/alpine/audit.py "$run" --sha256 "$expected_sha256" --authenticate
```

完整脚本在 `supplement/` 保留额外启动的原始记录。[补充审核器](../../tests/alpine/supplement.py)检查同一批次的 20 份串口日志，重新核对启动盘、变更后的索引、设备拒绝顺序、探针退出码、异常访问顺序和断电写层的连续性。输出的 `supplement-public.json` 保存证据树摘要和主公开报告的 SHA-256。下式使用主公开报告的可信摘要，与上式的 `acceptance.json` 摘要分别保存。

```sh
python3 -B tests/alpine/supplement.py "$batch/supplement" "$batch/main-public.json" \
  --sha256 "$public_sha256"
```

`tests/alpine/evidence.py` 为其他环境保留手工证据采集和缺项检查。它不能替代系统运行器。这里的验收对象仅为 QEMU TCG virt，真机和同 ISA 的 Linux 对照须另行给出记录。
