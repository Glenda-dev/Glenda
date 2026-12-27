# KHI 同字节启动与控制序号

正式验收在隔离的 AArch64 QEMU 使用四架构介质。以下命令需要预先指定输出目录 out、用户选定的 xnu-12377.121.6 源码 X、MIG 命令 MIG 和 Glenda CLI GLENDA。版本和移植边界见 [XNU 说明](../../../runtime/xnu/README.md)。

```bash
KHI_COMMON_RX=1 KHI_LATE=1 KHI_REMAP=1 KHI_IDLE_TEST=1 KHI_REBIND=1 \
KHI_PREEMPT=1 KHI_PRODUCERS=1 KHI_CHANNELS=1 KHI_DISORDER=1 KHI_WRAP=1 \
  bash tools/xnu/build.sh "$out/mach" "$X" "$MIG"
python3 -B tests/virtualization/khi/check.py "$out/mach" --glenda "$GLENDA" \
  --resource-probe --access-probe --tool --channels --native-exports --disorder \
  --late-block --links --release --offline --placement both --timeout 260 \
  --icount --report "$out/common"
GLENDA_KHP="$out/mach" go test -race ./services/virtualization/chimera/...
bash tests/virtualization/khi/packets.sh
python3 -B -m unittest discover -s tests/virtualization/khi
```

## 契约和检查

两份 ELF 的入口和载体代码不同。可选的 `KHI_COMMON_RX=1` 在链接时将 RX 范围固定到同一 128 KiB 上界，正文超出即拒绝，默认仍分别按页对齐。监督者在正式交出内存之前检查固定 GPA 和总长，比较托管 KHS1 内拷贝，并记录完整 416 字节 KHB1 的 SHA-256。运行期间没有为此增加内存访问权限。

必需位为 0 至 3，提供在线目录位 4。仅已批准的通道配置额外提供透明流位 6 和类型化通道位 7。未协商的通道不能枚举、操作或直接通知。没有通道时仍兼容只选择 15 的载荷。启用通道的旧测试载荷需要重建以接受相应的位。物理直通和多 CPU 均未开放。检查器按实测值验证两条入口的选择、控制命令绝对序号和 avail、used 两个 16 位索引。

[固定步进结果](common-report.json)包含四次实际启动。启用全部开关时，共同协商值为 223，控制绝对序号为 65758，两个索引均为 222。每次启动包含[逻辑栈换页](remap.md)、[独立等待](idle.md)、[迟到结果](deferred.md)和[托管抢占采样](preemption.md)中适用于该入口的检查。该轮验证功能，没有作实时性能承诺。

C 端在两个映射基址上逐一拒绝所有截断长度，并检查非法计数、未支持的必需位、错误代次、保留位、重叠和不符的访问权限。拒绝时上下文原值保持不变。Go 端另检查未授权选项和未协商的设备访问。以上负例为宿主测试。

未指定扩展选项时，另以单片 release、固定步进分别启动了 [kernel 管理的 XNU Mach 适配载荷](common-default.json)和 [user 管理的独立 C 互操作样例](common-fixture.json)，各自覆盖 VM 与托管入口。完整配置启动后，将非法选项检查移到载体写入之前，随后复跑了这两组默认启动及 Go 负例。

`packets.sh` 同时在私有的 4 KiB 测试页上检查托管 KHS1。按绑定偏移放入 KHB1 副本，覆盖实例和代次不符、将 self GPA 当成副本地址、截断的 KHB1 长度、错误 TLS 和步长、角色重复、缺失角色、非法权限及绑定代次为零。对 kind 5，两个不同服务槽可以共存，重复同一槽必须拒绝。此检查只覆盖载荷对绑定记录的解析，实际权限和主体由监督者在运行时复核。
