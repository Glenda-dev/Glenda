# Alpine 3.25 镜像选择与复验

在仓库根目录执行 `export GLENDA_ALPINE_MIRROR=tuna`，同一轮下载、来宾安装和应用回放保持该值。执行 `unset GLENDA_ALPINE_MIRROR` 恢复默认。选择器只接受[白名单](../../tools/alpine/mirrors.py)中的名称。

| 值 | 宿主下载站 | 来宾应用仓库 |
| --- | --- | --- |
| `official`（默认） | `dl-cdn.alpinelinux.org` | `https://cdn.alpinelinux.org/v3.25/main` |
| `tuna` | 清华 `mirrors.tuna.tsinghua.edu.cn` | 同站 `/alpine/v3.25/main` |
| `ustc` | 中科大 `mirrors.ustc.edu.cn` | 同站 `/alpine/v3.25/main` |
| `nju` | 南大 `mirrors.nju.edu.cn` | 同站 `/alpine/v3.25/main` |

宿主通过 HTTPS 获取 `/alpine/v3.25/` 下的 Mini、基础包和自举仓库文件。应用安装只用选定站的 main。**[N2 公网验收](../../tests/alpine/wire/README.md)仍要求官方 `cdn.alpinelinux.org`**，国内镜像的成功记录不能代替 N2。N1 可从所选站准备锁定的输入，运行时仍使用隔离网络。

## 信任与失败处理

- [Mini](../../tools/alpine/rootfs.py) 固定 3.25.1 各架构的大小和 SHA-256，核对校验文件、发行签名和签名者指纹。公钥仍取自 `alpinelinux.org`。宿主 apk-tools 仍取自 Arch 归档，校验固定摘要和发行签名。
- [基础包](../../tools/alpine/prepare_base.py)按 [base-packages.json](../../tools/alpine/base-packages.json) 逐项校验。清单保留官方来源，镜像下载另记在标准错误。已有缓存可能直接复用，比较站点时每站使用新目录。
- 不自动换站，不关闭 TLS 或签名校验。缺少锁定文件、摘要不符、证书或签名错误均应失败。[应用安装](../../tests/apps/run.py)遇到可重试的 `TLS: unspecified error` 时，同一 apk 命令最多执行三次。七应用严格回放拒绝含重试的报告。换站或重跑使用新标签，保留失败记录。

## 宿主索引与包

需要三架构 `target/alpine/<arch>/source` 和 `target/alpine/packages` 中已认证的宿主 apk-tools 及签名。以下 Bash 命令在新目录中验证 main、community 签名索引，解析依赖，再离线重复解析。

```bash
set -euo pipefail
work=$(mktemp -d)
for site in tuna ustc nju; do
    export GLENDA_ALPINE_MIRROR="$site"
    python3 -B tools/selfhost/packages.py --output "$work/$site" --plan
    python3 -B tools/selfhost/packages.py --output "$work/$site" --plan --offline
done
for arch in x86_64 aarch64 riscv64; do
    for repo in main community; do
        sha256sum "$work"/{tuna,ustc,nju}/"$repo/$arch/APKINDEX.tar.gz"
    done
done
```

比较同架构、同仓库的三个摘要。索引会滚动更新，差异需要单独核查。要验证完整包集，另选一站下载，再用相同目录离线复验。[packages.py](../../tools/selfhost/packages.py) 会逐包验签，在宿主禁用目标脚本进行暂存安装，并检查版本集合、文件清单和工具架构。

```bash
export GLENDA_ALPINE_MIRROR=tuna
python3 -B tools/selfhost/packages.py --output "$work/tuna"
python3 -B tools/selfhost/packages.py --output "$work/tuna" --offline
```

## 七应用安装与离线回放

先按[应用测试说明](../../tests/apps/README.md)准备三架构系统卷、网络探针、QEMU、固件和引导镜像。选用已提交且与工作树中 `tests/apps/run.py` 一致的版本。回放时保留原路径下的卷和记录，使用原标签、镜像、提交号和镜像站。

```bash
set -euo pipefail
export GLENDA_ALPINE_MIRROR=tuna
label="tuna-$(date +%s)"
image=target/image/glenda-alpine/release/universal
revision=$(git rev-parse HEAD)
python3 -B tests/apps/run.py "$label" --arch aarch64 riscv64 x86_64 --image "$image"
python3 -B tests/apps/app_summary.py "target/apps-work/$label" --image "$image" --revision "$revision"
```

最后一条命令不启动来宾。它核对安装和重启记录、仓库、索引验签输出和摘要、应用结果及最终卷。国内源报告必须带有匹配的 `repository`，旧官方报告保持无该字段的格式。curl 和 wget 的下载摘要都必须与来宾 apk 验签的缓存索引一致。

## 已观察到的结果

- `mirror38` 的三站 Mini 摘要逐架构匹配固定值。三站与官方 CDN 的 24 次索引请求均返回 HTTP 200，同架构同仓库的 SHA-256 一致。`mirror39` 的 18 份国内索引也与这批摘要一致。三站在线和离线计划均得到 x86_64、aarch64 各 142 包，riscv64 141 包。计划只验证索引和依赖解析，未证明整套包下载成功。
- `tuna38c-replay.json` 记录清华源三架构七应用安装和同盘重启均通过，无重试。命令模型提交为 `fae3d41eaeaf397fa57a6414ecc124631894e4ec`。独立的 `web39` 首轮清华源 RV64 遇到 TLS 失败，七应用结果不能覆盖该失败。
- 在 `b778132` 的通用盘上，[七应用](acceptance/b778132d0d73/apps.json)重新安装、同盘重启并离线回放成功。首轮 `web39` 的 RV64 更新在同一地址连续三次中断。独立 RV64 对照组在四台新来宾上各更新三次，开关完整跟踪的次序为开、关、关、开，12 次全部成功，未确定先前中断原因。
- `web39b` 从新写层完整重跑。三架构的[Web、Node.js、OpenSSH 和 ABI 测试](acceptance/b778132d0d73/web.json)通过，在线安装均无重试。原始串口中有一条跟踪记录跨过发送命令时的采样边界，旧回放器把末尾的 `d=0x4` 当作命令输出。修正后的回放器只移除已在完整原始流中匹配到的跟踪记录。同一批记录连续回放的摘要一致。OpenSSH 只保存命令日志和相关系统调用，其他两组的安装地址、索引更新及退出码还与原始串口核对。
