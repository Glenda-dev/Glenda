# 原生 Nginx 跨节点试次

单机根目录与构建依赖见 [Buildroot 原生目标](../buildroot/README.md)。以下命令以仓库根目录为工作目录。准备经过哈希校验的 musl 1.2.6 与 Nginx release-1.30.9 归档，设置 `src` 指向归档目录。先生成四片 Nginx 和来宾调度程序。

```sh
work=$(mktemp -d)
tools/native/build-web.sh "$src/musl-1.2.6.tar.gz" "$src/release-1.30.9.tar.gz" "$work/web"
for isa in x86_64 aarch64 riscv64 loongarch64; do
    python3 -B tools/gonative/build.py "$isa" ./tests/cluster/guest "$work/node/$isa/init"
done
```

每个目标使用 Glenda 的动态加载器、线程和文件接口。可迁移的 LoongArch64 使用标量配置，构建末尾检查反汇编、动态导出入口、PT_TLS 和 Invoke 返回指令。两个目录 `sendfile-off`、`sendfile-on` 分别配置线程定位读取和线程 F12。相邻 JSON 记录四片输入的摘要和入口。调试日志保留上游的任务编号。交叉配置、类型、加载和传输适配分别见 `nginx.py`、`musl.py` 和 `runtime/native/musl/`。

GUB1 之后的只读 GMV1 记录开启迁移。在该模式中，mallocng 的匿名可写数据组使用已加入共享映射的 8 MiB 堆区。原有 brk、等待结果页、join 记录和加载器页互不重叠。超过容量时分配失败。应用直接调用 mmap 仍进入内存服务。另用 `GLENDA_MALLOC_GROUPS=map` 重新构建到新目录，可验证运行中申请的 mallocng 页通过映射服务加入 B。非迁移启动不会预留这 8 MiB。

## 运行与核验

准备当前内核、签名服务和 `glenda` 可执行程序。按 [隔离 RNIC 说明](../../tests/cluster/rnic/README.md) 设置 `rxe` 目录，包含 linux 和 initrd。以下示例使用三台 x86_64 Glenda 来宾、独立测试证书、TLS 1.3 和 A/B 共同受权的 PCI 共享页。四种架构各自使用相同的完整四片输入。不同配置需要重新启动。

```sh
for mode in off on; do
    python3 -B tests/cluster/run.py x86_64 --glenda ./glenda \
        --root "$work/node" --report "$work/report-$mode" \
        --cold-only --timeout 220 --rxe "$rxe" --workload nginx \
        --web 12 --web-root "$work/web/sendfile-$mode"
done
```

- `--web 0` 启动一个 master、一个 worker、两个线程池线程，使用远端文件和 TCP。应用线程仍留在 A。
- `--web 4` 等全部线程在已登记的 0407 返回点停下，将 TID 4 交给 B。TID 3 和 5 在 A 继续，master 保持在受控停点。仅测这一阶段时不能推断 A 可离线。
- `--web 12` 还启用可迁移等待。旧连接先读取 4096 字节，第二连接完成范围请求。服务端将第一连接初始提交额度限制在 65536 字节，记录每次 TCP 实际接受的前缀。额度耗尽和对端窗口背压需要分开判断。A 排空后按 5、3、2 次序交接。B 在旧卷关闭后重建文件视图，检查 inode、长度和修改时间。确认原卷写者失权、服务清点完成后，监督程序停止 A 来宾及其隔离适配器。B 验证断线及新一代卷，再释放原连接的提交额度。
- `--profile 1 --allow-isolated-rc` 只用于获准的隔离 RXE 试验。独立设备测试与三机业务测试分别记录。模拟共享页、RXE 计数和用户态 TLS 记录各自只能证明对应路径。

`membership.json` 的 `nginx.execution` 记录关联的任务号、两个来宾各自的日志行、控制平面摘要、移交等待的原操作号和映像身份。核验用应用任务发布、B 完成文件操作、A 的 epoll 分派及同编号回调形成因果顺序。跨节点时间戳不能直接相减。撤离额外保存 `fresh-evacuation.jsonl`，其中的客户端时间来自同一单调时钟。判断原连接延续还须看 B 的同一 TCP 对象和实际已提交的前缀。有界等待会拒绝任务回调缺失、传输总量不符和状态摘要不同的试次。

低号 FD 接管限于本次配置所需的终端和一对已排空的 Unix 控制端点。目标端重新分配本地对象，恢复共享描述符、关闭标志、异步通知、信号处置和线程掩码。存在未读控制消息、待传 FD 或正在执行的处理器时推迟切换。阶段 4 只交接 TID 4 的待决集合，master 的进程待决事实留在 A。阶段 5 交接其余线程及进程的待决集合和发送者信息。目标已有冲突待决事实时拒绝覆盖。此夹具没有验证任意 Unix 程序的所有状态、无预告断电恢复或物理硬件时延。

## 独立的跨机 libc 验证

沿用上面的节点和传输环境。先构建 `build-web.sh` 的四份 sysroot，然后单独生成 [libc-move.c](../../tests/native/libc-move.c) 的四片输入。

```sh
tools/native/build-libc-move.sh "$work/web" "$work/libc"
for isa in x86_64 aarch64 riscv64 loongarch64; do
    python3 -B tests/cluster/run.py "$isa" --glenda "$glenda" \
        --root "$work/node" --report "$work/libc-$isa" \
        --cold-only --timeout 320 --rxe "$rxe" --workload nginx \
        --web 12 --web-libc --web-root "$work/libc"
done
python3 -B tests/cluster/libc_move.py --matrix --stream "$work"/libc-{x86_64,aarch64,riscv64,loongarch64} > "$work/libc-report.json"
```

`--web-libc` 选择 `usr/bin/libc-move` 并单独记录 `libc_move` 结果。此程序复用同一组文件、TCP、等待和撤离服务，使用两条普通 TCP 流进行同步，不承担 HTTP 验收。TID 4 从 25 层调用栈进入迁移，B 保持向下舍入，A 的 TID 3 仍使用默认舍入。A 通过迁移前保存的指针更新 B 的栈和线程局部变量，双方对同一原子变量各加 1024。A 离线后检查同一文件对象偏移连续、条件取消后的锁归还、原等待恢复、两种 eventfd 模式、SIGUSR1 的待决与处置、新页和新线程，以及耗尽描述符后的恢复。核验需要三个节点完整四片构建日志和实际运行日志。


原 TCP 连接在 A 上用 MSG_PEEK 确认 3 字节，然后 MSG_WAITALL 读取这段前缀并经 epoll 进入可移交等待。只有 A 和其网络端点都已停止，客户端才发余下 6 字节。核验器同时检查同一个 TCP 对象在 B 的请求长度为 9、9、6，结果长度为 3、3、6。

另外可用 `tests/native/port-cuts.sh "$work/web" "$work/port"` 单独构建故障夹具。把 ISA 循环的 `--web-root` 改成 `"$work/port"`，报告目录改为 `"$work/port-$isa"`。最后运行 `python3 -B tests/cluster/libc_move.py --matrix --port "$work"/port-{x86_64,aarch64,riscv64,loongarch64}`。此处的额外导出函数只编入夹具使用的 libc 副本，不修改生产 SDK。它在原 Port 上连续两轮重投登记、尝试超额提交、主动取消、复取批次，并插入上轮 ACK。

使用 `tests/native/port-cuts.sh "$work/web" "$work/signals" --signals` 生成独立的 C8 夹具，将上述循环的根和报告前缀改为 `signals`，用 `python3 -B tests/cluster/libc_move.py --matrix --signals "$work"/signals-{x86_64,aarch64,riscv64,loongarch64}` 复核。处理器内尝试停点后必须在 A 上继续。A 在换掩码前登记 SIGUSR2，TID 4 开始在 B 上运行后由 A 的 worker 发出 SIGURG。两次交接完成后，B 的 master 先后处理这两个信号和两次 SIGUSR1。测试 libc 对每次 Signals.take 复取原号，比对全部 32 字节，并以十六进制记录交付序号。

对管道和 W2，执行 `tests/native/port-cuts.sh "$work/web" "$work/pipe" --pipe`，原运行循环的根和报告前缀均改为 `pipe`，复核选项使用 `--pipe`。同样方式可换成 `--claim`、`--maps`、`--reuse`、`--select`、`--levels`。后五个选项依次增加 W6 领取后未确认切点、匿名映射两端联合发布与移除、保留别名时的编号复用和 FILE 预读、零超时 select、Ready.1 与 Ready.2 等待，每一级都保留前级检查。每次使用新目录，避免混合不同的夹具。

`--mixed` 再加入低号控制通道、标准输出和高号 eventfd 的同次 poll 与 pselect。用 `--mixed-pending` 可以改测低号控制通道与高号 C 端 TCP 的同次阻塞 poll。后者用测试版 recvfrom 选择 poll 等待后缀，不包含 W6 已领未确认或 FILE 预读的切点。两个选项构建和复核必须一致。

交接方和接收方要一起重建内核、Unix 文件、进程和套接字模块以及 Go 来宾。树内控制快照 GNC1 已升到版本 2，旧快照会被拒绝，公开 Native ABI 和 Wait IDL 不变。混合等待只接受可导入的控制通道和标准流，任意低号管道不在该路径内。临时信号掩码另有独立试次。

`--messages` 在 `--mixed-pending` 基础上向 B 的非阻塞 AF_UNIX 数据报对发出一份零长度和一份 6 字节消息。A 保留未消费队列，B 核验 MSG_PEEK、MSG_TRUNC 与队列空。客户端在 A 与其 RNIC 进程退出后发送后六字节并半关闭写方向。应用对 C 原 TCP 连接调用 WAITALL(12)，收到 9 字节短结果、再读 EOF，并继续反向发送。

`--pipe-claim` 单独验证 Pipe.read 已消耗、结果已保存但 readv 尚未写入用户向量时移交。构建前需要同步更新内核、来宾 Go 服务及四片 musl，且启动目录授权 `wait.pipe`。运行沿用 `--web-libc --web 12`。以上两组均需先调用 `tests/native/port-cuts.sh` 构建独立目录，再以同名选项调用 `tests/cluster/libc_move.py --matrix` 复核。

### 部分写入、WAITALL 和延迟交付的 PEEK

`--prefix` 用同一线程的嵌套调用建立确定的交接点。测试版 libc 先将 TCP 的 3 字节 PEEK 结果保存在栈上，暂不复制给调用者，再发起 9 字节 WAITALL。只收到 3 字节时，对另一条非阻塞管道写入 4196 字节。剩余 3996 字节空间不足以接纳 4096 字节原子写，随后 5000 字节写只能接纳 3996 字节。保留该写入的返回值，在独立管道的 readv 已领取 100 字节时交接。原 TCP 连接可读后写调用才能返回。宿主在 A 和其适配器退出后才给出 6 字节后缀。B 核对整条管道内容，只补写 1004 字节，再完成 WAITALL 和原始 PEEK。该停点验证服务已答复、libc 尚未把结果交付给应用的场景。它不模拟服务提交后答复丢失。

使用同一测试目录在两种配置下分别冷启动。下列第二种配置仅适用于获批的隔离合成数据，控制面始终使用双向 TLS。两组都保留原始日志和 membership.json，复核时校验每片应用和测试 libc 的摘要。

```bash
tests/native/port-cuts.sh "$work/web" "$work/prefix" --prefix
for isa in x86_64 aarch64 riscv64 loongarch64; do
    for profile in 0 1; do
        opts=()
        if [[ $profile == 1 ]]; then opts+=(--allow-isolated-rc); fi
        python3 -B tests/cluster/run.py "$isa" --glenda "$glenda" \
            --root "$work/node" --report "$work/prefix-$profile-$isa" \
            --cold-only --timeout 320 --rxe "$rxe" --workload nginx \
            --web 12 --web-libc --web-root "$work/prefix" \
            --profile "$profile" "${opts[@]}"
    done
done
runs=("$work"/prefix-{0,1}-{x86_64,aarch64,riscv64,loongarch64})
python3 -B tests/cluster/libc_move.py --prefix --both-profiles --matrix "${runs[@]}"
python3 -B tests/native/prefix_replay.py "${runs[@]}"
```

### 私有条件变量的多等待者

使用上一节的构建与运行命令，将选项 `--prefix` 换成 `--conditions`，目录名中的 `prefix` 换成 `conditions`，最后运行 `python3 -B tests/native/conditions_replay.py "${runs[@]}"`。仍使用测试版 libc 和独立应用。三机成员、密钥、传输与撤离要求相同。

TID 4 和 5 在同一个私有条件变量等待。撤离 A 后，B 新建 TID 7 等待广播，TID 6 定时等待。持有互斥量时取消 TID 4，等到 TID 4、6 都将重新加锁再广播。测试版 libc 在 musl 进入重新加锁步骤前记录返回类别，在等待适配器核对 `FUTEX_REQUEUE | FUTEX_PRIVATE` 成功且恰好移动一项。TID 5 恢复原等待，重排 TID 7 的等待并释放互斥量。检查四个等待者各自的锁、返回或清理结果。两个私有键由 B 本地协调。这一试次与三机 `--workload pairs` 的跨归属 Word 服务试次分别核验。

### 定时取件与临时信号掩码

分别复用上方 `--prefix` 的双配置命令，按下表替换构建选项、回放选项、目录名和末行脚本。分开保存两组产物和原始报告。需要重建支持单调时钟桥、Port 取件期限与观察票据的内核和来宾。

| 试次 | 替换 `--prefix` | 替换目录名中的 `prefix` | 替换 `prefix_replay.py` |
| --- | --- | --- | --- |
| 原等待未完成时取件超时，同批重新授权 | `--take` | `take` | `take_replay.py` |
| 临时掩码下的混合等待与撤离 | `--masks` | `masks` | `mask_replay.py` |
