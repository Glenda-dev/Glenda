# KHI 完成中断对照

按[共同启动配置](common.md)构建一次 Mach 载荷。以下两次运行均为四架构介质、kernel 部署和固定步进 TCG。每次都启动硬件与托管入口。保留各自的原始串口日志以便按摘要复核。

```bash
for mode in direct linked; do
  extra=()
  if [ "$mode" = linked ]; then extra+=(--links); fi
  python3 -B tests/virtualization/khi/check.py "$out/mach" --glenda "$GLENDA" \
    --resource-probe --access-probe --tool --channels --native-exports --disorder \
    --late-block --release --offline --placement kernel --timeout 260 \
    --icount "${extra[@]}" --report "$out/$mode"
done
python3 -B tests/virtualization/khi/spi.py "$out/direct" "$out/linked"
```

硬件入口使用 SPI 64。日志的 kind=0 表示没有建立 VmLink，按 GIC 电平字段提交。kind=2 使用 0326 登记独占生产者、0328 更新电平，停机时复核撤线和 0327，随后对旧绑定更新必须返回 Stale。变更数在提交电平后累加，包括停机清线。计数反映输入线变化，无法据此推算来宾中断处理次数。托管入口不建立硬件绑定。

请求端仍使用原 HVC 0xc6004703。两组均检查无 MMIO 门铃匹配、无门铃唤醒，以及重复通知不新增 used、读结果与状态一致、复位后丢弃迟到数据。该试验只覆盖完成端的优化。没有登记 kind 1，没有改变 HVC 语义，也没有测试物理设备拔除。

[对照结果](spi-report.json)中两次硬件启动均记录 6 次变化。四次启动使用同一宿主内核，KHB1 摘要、控制序号 65758、索引 222 和协商值 223 均相同。
