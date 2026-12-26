# C3 客体导出通道联调

本组仅验证客体协议、独立传输队列和关闭。监督者探针经签名 Chimera 和 KHI 收发。三个原生工具的启动、审计和终端授权沿用 tool-v2。这组探针没有把文件和 Agent 的操作计入 Native 客户端。

在仓库根目录完成 runtime/xnu/README.md 的源码、MIG 和 glenda 构建准备后运行。X 指向 xnu-12377.121.6，MIG 和 GLENDA 均指向可执行文件。

```sh
out=$(mktemp -d)
KHI_WRAP=1 KHI_CHANNELS=1 bash tools/xnu/build.sh "$out/mach" "$X" "$MIG"
python3 -B tests/virtualization/khi/check.py "$out/mach" --glenda "$GLENDA" \
  --resource-probe --access-probe --tool --channels --links --release \
  --move-probe --offline --report "$out/report" --placement both --timeout 260
```

channel-report.json 记录一次完整的普通 TCG 四片 UEFI 重跑。内核和用户部署均分别经过硬件虚拟化路径与托管路径。四次都验证透明流受阻后逐字节回显、只读 /motd 打开读取 19 字节并关闭、Agent 运行内建程序 1 输出 20 字节并关闭。共五次 KHR1 请求及对应回复。程序 1 在 Mach 任务 B 的恢复点执行，静态链接进测试镜像。该入口不提供 Darwin 进程加载或 shell。虚拟化硬件路径由 QEMU 模拟。

此前普通 TCG 尝试中用户部署的硬件路径在终端工具调用阶段遇到 Manager Timer 和 -44，按原预算停止。重跑未更改日历或超时。此记录仅说明功能通过，不作连续可靠性或实机时延结论。
