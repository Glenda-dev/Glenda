# 手动构建和发布通用内核镜像

[Universal kernel image](../../.github/workflows/kernel-image.yml) 只响应手动触发。
[GitHub 的手动运行规则](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow)
要求默认分支包含工作流。当前先在 `next` 维护，合入默认分支后才会出现按钮。

1. 在 **Actions → Universal kernel image → Run workflow** 选择包含工作流的分支。
2. 保持 `publish` 关闭，从该次运行下载 `glenda-<完整提交号>`。
3. 需要发布时，在发起这次构建时勾选 `publish`。构建和校验全部成功后，独立发布任务会在同一提交上创建标签和同名 GitHub Release。只有这个任务有仓库内容写权限，且仅可从分支发布。

两种方式都保留 Actions 构件。发布任务重新下载同一次构建的结果，核对构建任务传递的校验清单摘要、四个文件的摘要、四架构切片集合和提交号。已有同名标签会使发布失败。遇到上传中断时，先检查该版本的草稿和标签，脚本不会覆盖已有版本。
[GitHub CLI 发布命令](https://cli.github.com/manual/gh_release_create)负责创建 Release 和上传附件。

## 文件和运行方式

| 文件 | 内容 |
| --- | --- |
| `glenda.img.zst` | 完整 GPT 启动盘，包含 ESP、四个原生 UEFI 加载器、FatELF 内核、24 个模块及签名启动索引 |
| `kernel.fatelf.zst` | 同一启动盘里的四架构内核，单独提供便于检查 |
| `boot.index` | 与启动盘逐字节一致的签名启动索引 |
| `manifest.json` | 提交、切片、加载器、模块列表、绑定目录摘要和解压后的文件大小与 SHA-256 |
| `SHA256SUMS` | 上面四个下载文件的 SHA-256 |

把五个文件放到同一目录。以下命令在与清单中提交对应的源码检出目录运行。
将 `IMAGE` 设为下载目录。先准备 [宿主工具和固件](../../README.md#host-setup)，再按需选择
`riscv64`、`aarch64`、`x86_64` 或 `loongarch64`。四者共用同一张启动盘。

```sh
set -eu
IMAGE="$PWD/target/release-image"
(
  cd "$IMAGE"
  sha256sum --strict --check SHA256SUMS
  zstd -d glenda.img.zst
  jq -r '.files["glenda.img"].sha256+"  glenda.img"' manifest.json | sha256sum --check
)
python3 -B tools/alpine/fixtures.py aarch64
python3 -B tools/selfhost/ssh.py aarch64 --image "$IMAGE" --command 'uname -m && cat /etc/alpine-release && apk --version'
```

交互时将 `--command` 及命令替换为 `--shell`。系统另外挂载本机生成的对应架构 Alpine 3.25.1 ext4 根卷。每次启动使用独立副本。已经准备好[离线软件包](../selfhost/README.md)时，可加 `--mirror target/selfhost-apk`。公开构件不包含测试账户、根卷、SSH 包或签名私钥。

## 构建检查

[宿主准备脚本](setup-host.sh) 面向干净的 GitHub `ubuntu-24.04` x86-64 运行器。它固定 Rust nightly、LLVM 23、Go、mtools、LLGo 和 EDK II，预取主工作区与网络模块两套锁文件的依赖。已按同一版本准备环境和离线缓存后，可在干净的源码目录本地执行以下步骤。输出目录必须是新目录。

```sh
python3 -B -m unittest discover -s tests/ci
CARGO_NET_OFFLINE=true GOPROXY=off cargo xtask --offline media riscv64-linux aarch64-linux x86_64-linux loongarch64-linux
python3 -B tools/ci/package.py --revision "$(git rev-parse HEAD)"
```

构建器为新工作区生成独立模块密钥，对启动索引验签并尝试装载各架构模块。相同提交的独立构建可以有不同的镜像摘要。打包器复用 Alpine 验收的介质检查，回读 GPT、FAT、四个 UEFI 应用、100 个 ELF 切片及服务绑定，逐一比对构建产物，再检查压缩往返。完整的 [Alpine 运行验收](../../docs/implementation/alpine.md) 单独执行。工作流只做构建和介质验证。
