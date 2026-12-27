# 优选 MSI-X 与自动运行时的联合验收

使用按 [装入器策略](msix-preference.md) 设置 `GLENDA_BLK_MSIX=prefer` 构建的同一份启动镜像。每个架构使用各自的 Alpine 根盘和静态探针。按下面的方式顺序执行，每个报告目录必须尚不存在。可设置 `--root` 和 `--sysroot` 覆盖 `msix_block.py` 的默认输入。

```sh
python3 -B tests/platform/test_msix_prefer.py
for arch in x86_64 loongarch64; do
    image=target/v1/sym/equal8Prefer.img
    out=target/v1/sym/equal8Prefer-$arch
    python3 -B tests/platform/msix_prefer.py --arch "$arch" --image "$image" \
        --report "$out" --min-free 7169 || exit 1
    python3 -B tests/platform/msix_prefer.py --arch "$arch" --image "$image" \
        --replay "$out" || exit 1
done
```

每次在新的根盘副本上启动四核 TCG，挂载前仍检查八链批量轮询。装入器必须在内核入口前记录唯一的 `BLK_MSIX policy=prefer`。以下列出预期值，实际结果以原始日志和重算摘要为准。

| 场景 | 硬件差异 | grant / reason | 内核要求 |
| --- | --- | --- | --- |
| normal | 槽 4 | 1 / available | auto 选择 async |
| move | 槽 13 | 1 / available | auto 选择 async，四路均绑定 BDF 0x68 |
| novectors | 根盘 vectors=0 | 0 / no-vectors | auto 在零票据时回退 poll |
| strict | 同 novectors | 0 / no-vectors | 显式 async 在预读前拒绝，清退计数均为零 |
| remapping | 仅 Q35，intel-iommu 提供 DMAR | 0 / remapping | auto 在零票据时回退 poll |

strict 保持装入器优选，专门检查内核严格请求。装入器自身的 `GLENDA_BLK_MSIX=1` 拒绝仍由 `msix_block.py` 覆盖。LoongArch64 不模拟 Q35 的 DMAR。

成功启动时沿用 `automatic.inspect` 核对策略、两次事务、重载、退出刷新与环境回收。异步检查包括设备归属、分阶段提交、写回、分区代次、无在途票据和按控制器累计清退字节。回退必须先出现 `IO_POLICY` 和 `IO_FALLBACK reason=context tickets=0 mode=poll`，随后才能报告根盘大小。回退禁止任何设备通道或票据。每个成功场景保存宿主从 /io-proof 读出的 4096 个 B 字节和 `e2fsck -fn` 的五阶段检查。严格拒绝场景只保存串口日志，采集时另检查临时根盘摘要未变。

`--replay` 无需启动来宾。它从探针、输入元数据和每个场景的原始文件重算 `summary.json`，要求与原件逐字节一致。额外指定 `--arch`、`--image`、`--root` 可核对外部输入。保留原目录，勿将重放输出重定向到目录内。未指定外部介质时只能检查记录中的摘要和文件间的一致性。摘要不提供来源认证，重放也无法重新检查已销毁的临时根盘。宿主单测只覆盖命令构造和解析边界。
