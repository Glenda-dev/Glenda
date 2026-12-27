# 运行时块设备证据回放

在仓库根目录运行。每个目录是生产脚本一次完整的输出，保留原来的日志、探针、校验结果与清单。回放不会启动 QEMU、修改原始证据或重新生成缺失的摘要。

```sh
set -eu
set -- --same-image
for arch in riscv64 aarch64 x86_64 loongarch64
do
    set -- "$@" --suite "$arch" "$raw/worker-$arch" "$raw/async-$arch" \
        --checks "$arch" "$raw/journal-$arch" "$raw/error-$arch" "$raw/cancel-$arch"
done
for arch in x86_64 loongarch64
do
    set -- "$@" --grant "$arch" "$raw/grant-$arch"
done
python3 -B tests/platform/runtime_report.py "$@"
python3 -B tests/platform/test_runtime_report.py
```

- 每架构一组 `--suite`，依次指定普通 worker 与带两阶段收据的异步矩阵。可按架构整组追加 `--checks`，顺序为日志、错误、取消。仅 PCI 可追加 `--grant`。缺项不会被补算，检查完整覆盖时应传齐以上各组。
- 每个目录都交由对应生产脚本执行 `--replay`。每架构检查启动镜像与根卷摘要、探针架构、矩阵角色、设备中断和回收证据。不同架构的根卷可不同。`--same-image` 要求所有架构使用相同的测试 ESP，PCI 默认配置对照组也须彼此相同。未传此选项时可并列展示多份镜像，按架构列出摘要。
- 同时缺少 inputs.json 和 summary.json 的历史授权目录只能显式使用 `--unbound-grant ARCH DIR`，由 `msix_block.py --replay DIR --unbound --arch ARCH` 检查。输出保留 `bound=false`，不可用于统一镜像结论。历史日志只能验证平台、案例、容量及探针匹配，无法追溯绑定当时的镜像和根卷。
- 独立检查按分区代次、请求、槽和线程重建收据。允许先暂存后乱序返回，要求收集和成功刷新先于暂存。对清洁卷和有依赖的日志事务，在内存中删改真实收据，检查重复、提前、错误身份、单条或成对错误代次等。只有语义上必须暂存时才测试缺失，直接返回与立即暂存后返回无法仅凭后续顺序区分。保存日志的摘要另由生产脚本检查。
- 成功时标准输出为紧凑 JSON，仅含架构、摘要、受限标记和计数。runtime_runs 包括 worker、异步及已选诊断，grant_runs 另计。tickets、vectors、workers 只统计前两组矩阵。stored_mutations_rejected 统计内存负例，无额外启动。evidence 是本架构全部回放结果按键排序并以紧凑 JSON 编码后的 SHA-256。结果用于比对留档的一致性，不能证明原始材料的来源或代替签名。公开时仅发布成功输出，保留私有原始目录以便复核。
