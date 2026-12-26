# 验收来宾构建的通用介质

当前使用 `glenda-builder-evidence-2`。验收前必须有产品提交对应的 Git 对象。浅克隆缺少该提交时，在宿主复核仓库执行 `git fetch https://github.com/Glenda-dev/Glenda.git "$PRODUCT_COMMIT"`。复核工具从本地受信 Git 对象取得目录树，按 inode 只读遍历已关机工作卷的 `/opt/work/src`。除顶层 `.git` 和 `target` 两个真实目录外，逐项核对路径、文件类型、内容、Git 可执行位和符号链接目标。它不会执行卷内 Git 或跟随源码链接。公开摘要中的 `source_tree` 和 `source_files` 分别给出目录树 ID 与核对的文件数。

多次续建须保持构建器架构、产品提交、工作负载和依赖清单不变。允许在同一工作卷上更换引导盘。每次失败都需有非零编译退出码、独立的构建报告与串口记录，并能接上下一次的卷摘要。三种架构重新引导的串口摘要须各不相同。未提供停机卷的报告不能用于封存验收。停机核对描述的是最终文件状态，无法证明整个编译期间从未修改过源文件。

只有 SSH 退出码为 255 且 QEMU 返回码为 -9 的失败记录才可标记 `interrupted: true`。该记录须提供 `stopped_fsck` 的 SHA-256，不能同时提供 `after_fsck`。紧接着的续建记录须用 `recovered_from` 引用这次中断的 `report` 摘要。其他记录不得声明恢复。

使用完整的三架构 Glenda 自举输出。原有 `tests/alpine/verify.sh --offline --amd64` 路径保持本机构建和签装。增加 `--sealed` 后，仍运行原有宿主测试、Alpine 根卷和动态探针准备、63 次主验收及 30 次补测。跳过宿主重新编译和签装待验系统。N2 仍要求来宾真实访问 Alpine 公网仓库。

先用 [自举证据检查程序](../../tools/selfhost/evidence.py) 在停机工作卷上复核原始记录、Git 提交、依赖清单、镜像和三架构重启。妥善保管输出的公开 JSON，另经可信渠道固定其 SHA-256。自举有多次续建时，按从早到晚的顺序重复传入 `--previous`。下例假设首次成功，环境变量 `REPORT_SHA256` 指向事先固定的自举 report.json 摘要。

```sh
python3 -B tools/selfhost/evidence.py "$BUILD" --bootstrap "$BOOTSTRAP" \
    --inputs "$INPUTS" --disk "$DISK" --sha256 "$REPORT_SHA256" --output "$BUILDER_JSON"
```

在仓库根目录使用原始导出的 media 目录、上述 JSON 和独立保存的摘要 `BUILDER_SHA256`。不得将待测目录内临时计算的摘要作为信任依据。只读预检不启动来宾。

```sh
python3 -B tests/alpine/sealed.py check --sealed "$BUILD/media" "$BUILDER_JSON" "$BUILDER_SHA256"
tests/alpine/verify.sh --offline --amd64 --sealed "$BUILD/media" "$BUILDER_JSON" "$BUILDER_SHA256"
```

预检限定三架构、24 个模块、27 条绑定、75 份随介质导出的独立 ELF，并核对 ESP、装载器、FatELF 切片及整个 product.json 的摘要。验证环境须匹配自举检查记录，包括各架构配置、固件、QEMU 版本和 AMD64 加速器选择。预检依赖已固定的自举证据，运行中的签名批准和错误绑定拒绝仍由原有引导与串口检查验证。不要在验收期间修改源码或介质。

成功后，批次目录内的 `sealed-public.json` 把自举来源、主验收和补测摘要绑定在一起。`product_commit` 是来宾从 GitHub 取得的产品提交。`harness_commit`、`harness_modified` 和 `harness_worktree_sha256` 标识执行验收时的宿主源码，对应 `main-public.json` 中的提交和工作树。两个提交可以不同。旧产品仍须完整通过现行验收。保留私有批次目录和原始介质，单独固定输出的封存 SHA-256。只发布公开摘要。

使用受信任的封存摘要回放全部记录。回放重新核验 N2 签名、串口、日志摘要、引导次数及两份公开报告，不运行虚拟机。

```sh
python3 -B tests/alpine/sealed.py replay --sealed "$BUILD/media" "$BUILDER_JSON" "$BUILDER_SHA256" \
    --batch "$BATCH" --sha256 "$SEALED_SHA256"
```

## 显式验收四目标介质

默认继续按三架构检查并回放旧记录。四目标使用带 LoongArch64 的独立引导盘、对应的四架构依赖清单和新工作卷。先按[自举准备说明](../../tools/selfhost/README.md)准备构建器及四个 Alpine 根卷。每台构建器从 GitHub 克隆同一已发布提交，来宾验证依赖并构建，停机后分别引导来宾生成的四个切片。下例展示单台构建器的完整验证流程，摘要变量均取自独立保存的可信记录。

```sh
python3 -B tools/selfhost/rebuild.py "$BUILDER" --commit "$PRODUCT_COMMIT" \
    --image "$BOOTSTRAP" --inputs "$INPUTS" --disk "$DISK" --output "$BUILD" \
    --targets aarch64 riscv64 x86_64 loongarch64
python3 -B tools/selfhost/evidence.py "$BUILD" --four-targets --bootstrap "$BOOTSTRAP" \
    --inputs "$INPUTS" --disk "$DISK" --sha256 "$REPORT_SHA256" --output "$BUILDER_JSON"
tests/alpine/verify.sh --offline --amd64 --loongarch64 \
    --sealed "$BUILD/media" "$BUILDER_JSON" "$BUILDER_SHA256"
python3 -B tests/alpine/sealed.py replay --four-targets \
    --sealed "$BUILD/media" "$BUILDER_JSON" "$BUILDER_SHA256" \
    --batch "$BATCH" --sha256 "$SEALED_SHA256"
```

单独运行 sealed.py check、finish 或 replay 时均需传入 `--four-targets`。四目标验收要求 100 份 ELF、四次独立重启、84 次主验收及 40 次补测。封存摘要新增 `targets`。回放时使用原始来宾产物和原批次，仍需复核全部摘要。

多机构建使用 `tests/selfhost/glenda_matrix.py --four-targets`，每台重复传入一次 `--run MEDIA BUILDER_JSON BUILDER_SHA256 BATCH SEALED_SHA256`，另传 `--output FILE`。默认要求 ARM64、RV64、AMD64 三台构建器分别产出四目标盘，合计 12 次产物重启。再加 `--four-builders` 时必须有第四台独立的 LoongArch64 构建器，合计 16 次产物重启。每次构建均须同源、同依赖、使用独立工作卷和验收批次。
