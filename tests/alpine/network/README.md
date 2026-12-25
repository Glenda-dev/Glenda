# N1 受控网络

夹具以普通用户创建独立的 Linux 用户与网络命名空间。只有该命名空间自己的环回接口启用。夹具仅在该命名空间的 lo 上添加文档保留地址 198.51.100.53/32，DNS 监听 UDP/TCP 53，HTTPS 监听 TCP 18443。客体流量通过默认网关 10.0.2.2 和 QEMU 用户网络到达该地址。不能启用 restrict，不能把命名空间外的 DNS、代理或网络接入本用例。N2 使用独立干净盘和正常公网配置。

## 端到端验收

准备好通用映像、目标架构的 system.ext4、动态探针和离线包缓存后，在新的输出目录执行下列命令。可用 `--image` 指定同时包含 glenda.img 和 boot.index 的目录。宿主需提供 libpcap、debugfs 和 e2fsck。

```sh
python3 tests/alpine/network/accept.py riscv64 target/n1-riscv64 --offline
```

运行器在四个独立写层上分别执行正常安装、主机名不符、索引损坏、包签名损坏测试。每层仅在首次启动前配置环境，加入 root 所有且权限为 0644 的 /etc/glenda.trace，内容为 `all` 加换行。全程由 PID 1 的交互 shell 执行命令。正常安装后使用同一写层重启，要求再运行 file 时没有网络取包，数据库、程序和魔数库的摘要与重启前一致。三个负例分别检查具体错误、退出码、数据库未改变且没有安装目标文件。

运行器用串口原始记录核对系统调用，用 QEMU 的 wire.pcap 核对 DNS 和 TLS 流量方向及长度，并用各层的 mirror/events.jsonl 核对域名、缓存、TLS 请求与响应摘要。缓存命中和过期由受控解析器记录，不推断 musl 存在进程内缓存。仅在五次启动和四层的只读文件系统检查均通过后生成 n1.json。该报告不覆盖 N2 和下文列出的空间不足、断电测试。

## 手动准备与启动

从仓库根执行，先准备相应 Mini 夹具。每轮使用新的输出目录。已缓存全部输入时可给 prepare 加 `--offline`。

```sh
arch=riscv64
out=target/alpine/$arch/n1-run
python3 tests/alpine/network/fixture.py prepare "$arch" "$out"
python3 tests/alpine/probe/build.py "$arch"
```

在首次启动前，仅对本轮的独立可写盘安装下列文件，然后记录初始摘要。

| 生成文件 | 客体路径 |
| --- | --- |
| `target/alpine/$arch/probe` | `/usr/local/bin/probe`，0755 |
| `$out/resolv.conf` | `/etc/resolv.conf` |
| `$out/repositories` | `/etc/apk/repositories` |
| `$out/ca-certificates.crt` | `/etc/ssl/certs/ca-certificates.crt` |
| `$out/repositories.wrong`、`repositories.bad-index`、`repositories.bad-package` | 负例盘的 `/etc/apk/` 同名文件 |

信任包按字节保留 Mini 的原有 CA 并追加本轮测试 CA，原始 Mini、宿主 CA 和生产盘保持不变。禁止复制私钥至客体。CA 私钥在准备阶段结束时销毁，服务器证书有效期两天。必须让客体使用正确实时时间。主机需支持非特权 user namespace、iproute2、OpenSSL 和仓库 Alpine 准备工具链。

使用以下前缀包裹现有完整 QEMU 命令。标准输入、输出和退出码直接传递。网络参数包含 `-netdev user,id=n0` 和 `-device virtio-net-device,bus=virtio-mmio-bus.1,netdev=n0`。不要重复配置同一设备。

```sh
python3 tests/alpine/network/fixture.py run "$out" -- "$@"
```

## 客体证据

客体使用 10.0.2.15/24、默认网关 10.0.2.2 和本轮专用 nameserver 198.51.100.53。不要配置 hosts 记录。仅在 Glenda 客体中运行下列命令，逐项记录实际返回码。安装前两个查询应确认对应包尚未安装。

```sh
/usr/local/bin/probe net
/usr/local/bin/probe dns
cat /proc/net/route
cat /proc/net/arp
apk info -e file
apk info -e libmagic
apk update
apk add file
apk info -v file libmagic
file --version
file /bin/busybox
sync
```

重启同一盘，复核软件包数据库、文件、版本和程序输出。镜像保留官方索引和 file、libmagic 5.48-r0 的完整签名字节。只提供这两个指定包，其他请求返回 404。prepare 先验证 Mini 的发布签名，使用固定的宿主 apk 和 Mini 自带密钥验证签名及签名索引中的版本选择，记录 SHA-256 与验证结果。宿主从未执行目标程序。

`probe dns` 使用目标 musl 的 getaddrinfo。检查 `events.jsonl` 中 fallback.n1.test 的 UDP truncated 和后续 TCP 应答，missing.n1.test 的 NXDOMAIN，以及 timeout.n1.test 的丢弃与客体耗时。cache.n1.test 的权威测试记录仅在真实查源时轮换文档保留地址，受控解析器缓存两秒。探针比较两次即时查询的值，三秒后再检查值改变。解析器的 miss、hit、expired 和 origin 日志共同验证缓存，不据此推断 musl 内部存在缓存。镜像访问另记录 SNI、TLS 版本、请求路径和成功传输的字节摘要。确认索引、file 和 libmagic 均有实际 GET。

## 负例和宿主自检

各负例从独立无缓存层启动，记录错误码与包数据库是否保持未安装状态。无需修改系统 DNS 或跳过签名与证书检查。

```sh
apk --no-cache --repositories-file /etc/apk/repositories.wrong update
apk --no-cache --repositories-file /etc/apk/repositories.bad-index update
apk --no-cache --repositories-file /etc/apk/repositories.bad-package fetch -o /tmp file
apk verify /tmp/file-5.48-r0.apk
apk --no-cache --repositories-file /dev/null add /tmp/file-5.48-r0.apk
```

wrong.n1.test 与 mirror.n1.test 同地址，服务端证书只有后者的 SAN。后两个负例分别破坏独立索引副本和 file 包副本的签名字节，签名覆盖的正文不变。prepare 要求宿主 apk 独立拒绝两个副本。第三组先下载，再显式检查本地包的独立签名。签名索引所引用的正文没有改变，不能用普通的仓库安装命令代替独立包签名检查。无默认路由、磁盘不足、中途断电和 N2 需由系统运行器独立安排。

以下命令只验证夹具，使用与正式轮次分离的目录，避免混合宿主与客体事件。

```sh
testout=target/alpine/$arch/n1-selftest
python3 tests/alpine/network/fixture.py prepare "$arch" "$testout" --offline
python3 tests/alpine/network/fixture.py run "$testout" -- python3 tests/alpine/network/selftest.py "$testout"
```

## 中断、空间不足与发布隔离

`network.disks.prepare_layer` 校验 `system.ext4` 的已记录 SHA-256，创建独立写层，注入本轮配置和探针，然后逐文件读回验证并执行只读 fsck。传入 `fixture=None` 时为 N2 准备默认 QEMU DNS，不引入 N1 的测试 CA 或镜像。首次启动后禁止再次调用该函数重建同一个写层。

以下命令各自使用新的专用目录，只在 Glenda 内运行目标 apk 与故障负载。默认使用公共引导映像目录，也可用 `--image` 指向包含 glenda.img 和 boot.index 的目录。

```sh
python3 tests/alpine/network/faults.py aarch64 interruption target/n1-interrupted --offline
python3 tests/alpine/network/faults.py aarch64 dependency target/n1-dependency --offline
python3 tests/alpine/network/faults.py aarch64 saturated target/n1-saturated --offline
```

- interruption 仅在该轮设置 `GLENDA_N1_INTERRUPT=libmagic`。镜像发送完整签名包的前 131072 字节后暂停，夹具等待 400 ms，再对自身启动的 QEMU 子进程执行 SIGKILL。记录发送长度、完整包摘要、TLS、停止信号和客体安装阶段。这项测试覆盖下载期间中断，不能说明中断时已有日志提交。
- dependency 先在客体写入 210 MiB，再请求安装 file。故障点为 libmagic 解包时的 ENOSPC。原厂 apk 可能继续安装依赖不完整的 file。必须报告独立的包查询、数据库摘要、文件状态和程序退出码，不能将文件系统结构完整等同于软件包事务成功。
- saturated 写至文件系统明确返回 ENOSPC，检查安装失败及重启后的数据库和文件。若安装状态变化则测试失败。

每轮先拒绝发布新写层。安装及故障后的同盘重启均使用独立串口记录，比较重启前与实际启动时的盘层摘要。随后验证原始基线不变，执行只读 fsck，将写层改为只读，生成 failure.json。所有故障层均保持隔离，不写入任何活动系统选择器。只有 `unchanged=true` 才表示指定的包和数据库检查未发现变更。dependency 的运行器可成功记录部分安装这一故障，不能把该命令退出零解读为通过包状态检查。正常安装验收还要求两个包均存在、命令成功、同盘重启验证成功和卷完整性检查通过。
