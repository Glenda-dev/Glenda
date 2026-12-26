# Linux Persona 共享文件探针

独立的 QEMU 试验保留常规 Linux Persona 的模块、ext4 引导和绑定。它检查已签名文件授权、用户映射、pthread 和正常退出。本节的 check.py 和 pair.py 分别用作本机及双端顺序对照。三节点同进程执行和未改动 Nginx 见[Linux Persona 跨机验收](../../../docs/implementation/linux-persona.md)。

## 运行

需要对应架构的 Alpine 固定测试卷、probe-sysroot、已配置的离线 LLGo 和 UEFI。单独的无授权启动可以使用现有 universal 镜像。脚本创建并核对私有卷副本，输出目录必须尚不存在。

```sh
python3 -B tests/cluster/persona/check.py aarch64 --output /tmp/persona-plain
```

另按 [RNIC 测试说明](../rnic/README.md) 构建 x86_64 Linux。下例中 `$LINUX` 指向包含 `arch/x86/boot/bzImage` 的构建目录。两端启动各自使用一个隔离的 QEMU PCI RNIC 窗口。三台 Linux RXE 控制器使用单独的虚拟网段。测试顺序启动 A、B，两者共享同一份 256 MiB 应用后备。

```sh
python3 -B tests/cluster/persona/pair.py --arch aarch64 \
  --glenda "$(command -v glenda)" --linux "$LINUX" --output /tmp/persona-pair-arm
```

可替换为 x86_64、riscv64、loongarch64，每次选择新目录。每节点保留构建日志、启动命令、授权输入、串口、关机结果。汇总见 `<输出目录>/<架构>/results.json`。RNIC RAM 文件在相关虚拟机退出后失效。重跑必须重新发现和签发。

## 授权与观察点

- `--config <架构>-linux --offline image --dev-slice --persona-fabric DIR` 使用独立的内部产品判别码，输出另存于 `linux-fabric/dev-slice`。普通 Linux 产品和 `--rootfs` 产品不能消耗这个授权。DIR 只接受 `etc/glenda/fabric.bin`、`etc/glenda/persona.map`、`lib/glenda/memory.abi`、`lib/glenda/memory.rel`。签名绑定内核、服务、策略和独立控制卷。UEFI 和 Rust 在使用前分别复核。设备窗口保持 Deferred，禁止普通 RAM 分配。
- persona.map 是本夹具的私有 192 B 记录。前 128 B 等于本节点 GFQ1，后八个小端 u64 为 inode、PID、区域字节偏移、字节长度、allocGen、joinGen、managerEpoch、access。PID 固定 1，access 可为 1 或 3。应用只能从本机文件描述符取得授权，不能选择后备地址或节点。文件中的公开标识与签名控制卷及实际 inode 必须完全匹配。当前假定整个受审 PID 1 启动环境可信。记录不等同于对 ext4 文件系统内任意程序的独立签名。
- 授权只允许 PID 1 主线程请求一次固定长度、零文件偏移的 MAP_SHARED 映射，线程组随后共享地址空间。支持完整撤销、地址空间退役和受控的页内内核复制。普通帧索引无法解析 BAR 地址，拒绝 fork 复制、普通重映射、拆分和改权。测试以 4 KiB 页运行。当前未支持跨进程批量加入、在线变更许可或跨 CPU 并行调度。
- 未授权子进程、超长、重复映射和撤销后重放必须失败。A 初始化，四个线程各做 256 次原子加法。B 加入后必须从 1024 继续到 2048。宿主读取后备并检查相邻页全部保持 0xa5。每个节点还核对 TLS、独立 TID、barrier、join、页尾系统调用复制、环境退役和文件系统一致性。测试由宿主串行确认 A 已退役后才允许 B 加入，未验证并发管理者或远端排空协议。

## AArch64 同进程并发探针

`remote.c` 是静态 Linux 用户程序，只用标准 Linux 系统调用。PID 1 先建立匿名共享等待页并 fork，子进程在其中等待；随后 PID 1 映射 2 MiB 已授权文件、建立 TCP 回环连接并 clone 共享地址空间的线程。A 的 Linux Persona 保有进程表、线程组、打开文件、TCP、等待队列和原 FD。B 只有获准的单页 RX 和这个线程的可写共享对象，包含栈、TLS 和堆。执行器从 clone 停止点继续，不能在 A 再运行这个子线程。A 与 B 各自在用户态忙等对方推进，交错分配 2048 个对象。任何一方缺席都无法完成。B 的真实系统调用陷入交回 A 的 Linux Persona 处理。最后由用户程序检查 TID、TLS、偏移、原 TCP 双向内容、私有等待、跨进程唤醒、子进程退出码与共享堆校验和。

可先运行无 Portal 的双机夹具。它只在 LinuxFabric 明确附加 `etc/glenda/worker.rx` 的情况下启用，A、B 在应用后备最后一个、从未映给 EL0 的受信页交换请求与回复。串口证据分别在 `node-1`、`node-2`。结果文件明确记为 `private-test-page`。

```sh
python3 -B tests/cluster/persona/remote.py --glenda "$(command -v glenda)" \
  --linux "$LINUX" --output /tmp/persona-remote
```

三节点探针使用签名的 `cluster-v1` 根和独立的 Go 原生 PID 1 控制器。构建根目录及控制器的示例见下。$RXE 需有 `initrd` 和 `linux/arch/x86/boot/bzImage`，即上述 RNIC 仿真产物。

```sh
root="$(mktemp -d)"
for arch in aarch64 riscv64 x86_64 loongarch64; do
  python3 tools/gonative/build.py "$arch" ./tests/cluster/guest "$root/$arch/init"
done
python3 -B tests/cluster/run.py aarch64 --root "$root" --workload persona \
  --glenda "$(command -v glenda)" --report /tmp/persona-cluster \
  --cold-only --dev-slice --timeout 220 --rxe "$RXE"
```

`control.py` 为 A、B 嵌入 Linux 产品审批表和 24 个原始签名模块包。嵌套包 GLP1 及代码页 GRX1 都是本夹具的私有文件格式。启动时先复核产品、模块及批准的 27 条路由，撤销整个临时写窗口，再进入独立服务页表。A 的 ext4 稀疏根盘由已签名页清单在私有内存里还原，仅含 worker 和 grant。Linux 环境没有物理存储或 NIC 的寄存器映射。原生控制器负责真实网络及控制盘。B 只运行经检查的用户现场，C 不获发应用窗口或 Linux 模块。

控制器使用受限平台调用 0x230–0x232。每次进入 Linux 根前先切到专用内核栈，每次执行用户代码最多连续 1 ms。A 通过现有 Portal 实例建立 A→B 的专用测试绑定。一次只允许一个在途续执行请求，操作号、成员引导代次、应用代次、TID、SP、TLS、PC 和标志都要通过校验。1408 B 现场分别用受权输入与输出传输区交割。该通路不使用双机夹具的通信页。测试无权定义新的外部协议号。

GRX1 探针覆盖预先准入的一页代码和显式共享的数据。GWN1 另走动态映射快照与只读副本验证，仅在三节点受信启动中使用。四个架构均有执行器，TCP 回环由 A 的 Linux 服务维护。
