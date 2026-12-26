# Alpine 原版 liburing 集成测试

本测试通过 Alpine v3.25 main 的动态库调用 Linux io_uring 接口。与[原始系统调用测试](../README.md)分开运行。宿主需要 Python 3.12+、Clang、LLD、llvm-readelf、GnuPG、bsdtar、pacman-key，以及按仓库流程准备好的四架构 `target/alpine/<arch>/source`、`probe-sysroot` 和 `target/alpine/packages` 中的宿主 apk-tools 及签名。来宾实测另需[启动镜像、系统卷、探针、固件和 QEMU](../../apps/README.md)。

## 准备和宿主对照

从仓库根目录执行。默认下载站为 Alpine 官方 CDN，可选用[国内镜像](../../../docs/implementation/alpine-mirrors.md)。`--inputs` 指向含 `main/<arch>/` 的包目录，默认 `target/liburing-apk`。已有完整包目录时，第一条构建命令也可加 `--offline`。

```bash
set -euo pipefail
T=tests/uring/liburing/check.py
INPUTS=target/liburing-apk
python3 -B -m unittest discover -s tests/uring/liburing
GLENDA_ALPINE_MIRROR=tuna python3 -B "$T" --build --inputs "$INPUTS"
python3 -B "$T" --host --inputs "$INPUTS" --offline
```

每次构建都会核对[固定摘要](packages.json)，用已认证 Mini 中的公钥和已验签的宿主 apk-tools 验证 liburing、liburing-dev 2.15-r0 和 linux-headers 7.2.1-r0 的签名。若上游已轮换版本，需使用保留的同版包。`--build` 临时展开头文件和库，检查动态链接依赖只包含 liburing.so.2 与对应架构的 musl。`--host` 通过本机架构的 Alpine musl 加载器运行，要求宿主 Linux 允许 io_uring。

## 来宾与离线回放

```bash
IMAGE=target/image/glenda-alpine/release/universal
python3 -B "$T" liburing1 --image "$IMAGE" --inputs "$INPUTS" --offline
python3 -B "$T" liburing1 --image "$IMAGE" --inputs "$INPUTS" --replay
```

默认运行 aarch64、loongarch64、riscv64 和 x86_64。单独运行时在两条命令中均追加相同的 `--arch riscv64` 等选项。每次新测使用新标签，记录位于 `target/apps-work/<标签>/<架构>`，可用 `--work` 更换父目录。原始记录和副本卷仅留在本地。

来宾在独立卷上执行 `apk verify` 和 `apk --no-network add`，只安装运行库。测试核对版本及库文件摘要。[探针](probe.c)通过 `io_uring_queue_init(4, ..., 0)` 创建队列。2.15 先尝试 NO_SQARRAY，当前 Glenda 返回 EINVAL 后由库自动回退。来宾调用 `io_uring_register_buffers` 要求返回 `-ENOSYS`，随后仍须完成十次 NOP、一次定位写和一次短读。逐项核验完成标识、返回值和数据，用 `io_uring_queue_exit` 销毁队列并确认描述符已关闭。Linux 宿主对照跳过仅针对 Glenda 的注册错误断言。

来宾正常关机后执行只读 fsck 并核验记录。`--replay` 自动禁止下载和启动，重新验签和编译，核对命令输入、带标签的串口退出码、探针轨迹、镜像与卷摘要、卷内文件及两份 fsck 日志。回放需保留原始产物、相同编译工具和输入包。
