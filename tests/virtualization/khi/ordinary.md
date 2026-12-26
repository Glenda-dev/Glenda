# KHI 普通 TCG 时钟对照

使用[重绑试验](rebind.md)完整的 Mach 配置，保留用户选择的 xnu-12377.121.6、单核任务调度和两条 KHI 入口。仅在隔离 QEMU AArch64 上执行。普通 TCG 没有固定指令步进。宿主执行控制器使用 `taskset` 选择四个近期空闲的不同物理核作为允许集合，没有独占或实时调度保证。真实宿主的抢占、内存压力和 TCG 翻译成本均可能影响来宾时钟。

```bash
KHI_WRAP=1 KHI_CHANNELS=1 KHI_DISORDER=1 KHI_PRODUCERS=1 KHI_PREEMPT=1 KHI_REBIND=1 \
  bash tools/xnu/build.sh "$out/mach" "$X" "$MIG"
python3 -B tests/virtualization/khi/check.py "$out/mach" --glenda "$GLENDA" \
  --resource-probe --access-probe --tool --channels --native-exports --disorder \
  --links --release --offline --placement both --timeout 260 --move-probe --report "$out/ordinary"
```

`--move-probe` 仅对托管入口做外部线程交接。样本中的任务 B 始终是单逻辑 CPU 上的 Mach 内部任务。四片指四种 ISA 的正式介质组成，实际使用 AArch64 启动。

## 记录解释

[终止记录摘录](ordinary-diagnostics.json)保留每次调用的末尾证据。检查器遇到首个失败即停止该次调用，缺少的组合没有执行。

* disorder-full 第 1 至 3 轮仅启用乱序文件请求，见[断开记录](../tool/disorder.md)。
* ordinary-reset 第 1、2 轮启用全部试验。两轮均通过内核管理的硬件和托管入口，随后在用户管理的硬件入口第二个文件客户端收到 Timer 并按预算停止。按现场签名 ELF（SHA-256 为 `21bc6eaf460d078f8406b0dbf9f6b95455580962e3d66e7312bf6d2d74365709`）反查，PC 0x20002880 和 0x200028bc 在 glenda_native::boot::protocol，较早的 0x2000242c 在 Boot::handle。中断位置不能说明耗时归因。
* timer-diag 保持相同预算，在失败时增加开始、截止和返回后采样的计数。原预算为时钟频率除 100 向上取整。observed 的采样时刻在向量返回及停表之后，早于 deadline 能证明提早收到中断，晚于 deadline 不能单独证明中断恰在到期后触发。第 1 轮为单片 user，第 2 轮为四片 user，两轮都通过了硬件和托管入口。
* 第 3 轮为四片两种部署，在内核管理的托管入口客户端工具的 ipc::invoke 停止。记录 start=656287542、deadline=656912542、observed=659911951。按 62500000 Hz 换算，返回后约 57.99 ms，超过 10 ms 预算约 47.99 ms。宿主内存压力同期存在，没有证据把这次停机唯一归因于内存、时钟或翻译器。
* [第 4 轮完整报告](ordinary-report.json)在四片、两部署、两后端同一轮内全部通过。一次通过无法证明普通 TCG 下的实时可靠性，不覆盖任何先前的失败。
