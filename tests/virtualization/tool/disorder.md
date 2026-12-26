# C3 并行文件授权和断开回收

`--disorder` 同时要求 `--native-exports --tool --channels` 和匹配的 KHI 映像。签名的 `clients-v2` 计划在[六个客户端](exports.md)的基础上再启动一次 FileSystem 客户端。两个 0520 文件客户端在不同地址空间执行同一个签名 ELF。两套独立的私有物理页覆盖代码、只读数据、堆、栈、启动块和 IPC 窗口。每个客户端只获得自己的文件代理逻辑句柄。

1. 两个客户端先后发送 lookup。每个请求同时持有 B2 和下游 D87 的未决回复。客体保留第一个请求的答复。
2. 第二个请求提交到 KHI 队列后，撤销第二个主体的授权并确认管理器拒绝旧引用，收回两层挂起 SEND 和该客户端地址空间。
3. 客体先回复 2。代理不向退出者发布逻辑句柄，也不重发 lookup。代理使用迟到的授权发送 File.close 3。收到 3 的确认后才接收 1，恢复存活客户端继续读和关闭。
4. 检查器核对七个主体不重复、两层回收、已关闭的迟到授权和回复顺序 2、3、1。丢失关闭回执、隔离和代次清理另由 Go 竞争测试覆盖。现场仅覆盖上述有界断开顺序，未演练任意多客户端在线重连。

## 复验

在仓库根目录指定独立输出目录 out、用户选定的 xnu-12377.121.6 源码 X、MIG 命令 MIG 和 Glenda CLI GLENDA。XNU 范围见[移植说明](../../../runtime/xnu/README.md)。

```bash
KHI_CHANNELS=1 KHI_DISORDER=1 bash tests/virtualization/khi/build.sh "$out/fixture"
KHI_WRAP=1 KHI_CHANNELS=1 KHI_DISORDER=1 bash tools/xnu/build.sh "$out/mach" "$X" "$MIG"
GLENDA_KHP="$out/mach" go test -race ./services/virtualization/chimera/...
bash tests/virtualization/khi/packets.sh
python3 -B -m unittest discover -s tests/virtualization/khi
python3 -B tests/virtualization/khi/check.py "$out/mach" --glenda "$GLENDA" \
  --resource-probe --access-probe --tool --channels --native-exports --disorder \
  --links --release --offline --placement both --timeout 260 --icount --report "$out/report"
```

[固定步进功能记录](disorder-report.json)采用四架构介质，在 AArch64 QEMU 验证两种管理器部署与两种 KHI 入口。固定步进不评价实机性能或跨核并行。普通 TCG 对照以 `--move-probe` 替换 `--icount`。前三轮中第一、三轮在保底角色超时停机，分别超过截止时间 786970 和 5382708 计数。第二轮内核部署两条路径停止并完成回收，用户部署在第二个文件客户端启动时遇到 Timer，按原预算停止。单片普通 TCG 的用户部署夹具两条路径均通过。未调整时限。
