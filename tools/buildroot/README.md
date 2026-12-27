# Buildroot 的 Glenda 原生目标

从仓库根目录运行。构建使用 Buildroot 2026.11、Clang、LLD、LLVM 工具、Python 3、GNU make 和 Rust。Rust 需要 `aarch64-unknown-none-softfloat`、`riscv64gc-unknown-none-elf`、`x86_64-unknown-none`、`loongarch64-unknown-none` 的 core 和 compiler-builtins。用户 C 代码由 `tools/native/cc` 使用对应的 `<isa>-unknown-glenda` 目标编译。

```sh
out=$(mktemp -d)
tools/buildroot/build.sh /sources/buildroot-2026.11.tar.xz "$out" /sources
cargo xtask rootfs "$out/output/images/glenda" -o "$out/output/images/glenda.cpio"
python3 -B tools/buildroot/manifest.py "$out/output"
python3 -B tools/buildroot/sysroot.py "$out/output"
```

第三个参数可省略。离线构建时该目录应包含 `musl-1.2.6.tar.gz`、`busybox-1.38.0.tar.bz2`、`release-1.30.9.tar.gz`。脚本和包的 `.hash` 会校验源码。设置 `GLENDA_XTASK` 为已构建的 glenda 命令路径后，第一条构建命令会自动完成打包和清单更新。修改外部适配源码后使用新的输出目录，避免 Buildroot 增量构建复用上一次的软件包戳。

## 产物与检查

- BR2_EXTERNAL 的 `glenda-system` 依赖 `glenda-musl`、`glenda-busybox` 和 `glenda-nginx`。Buildroot Kconfig 使用 AArch64 作为初始架构。这三个软件包各自迭代四个目标。构建仅调用 Glenda 包的目标，跳过标准 Linux 工具链、骨架与目标镜像。
- `output/glenda/fat-<isa>/` 留存编译日志、目标头、静态和共享 libc、探针和应用。Musl 1.2.6 的平台适配在 `tools/native/musl.py` 和 `runtime/native/musl/`，动态加载器与 libc 共用一个对象。动态程序要求 `/lib/ld-glenda.so.1`。Nginx 1.30.9 的平台、类型探测和传输选择在 `tools/native/nginx.py`，HTTP 逻辑与线程池保持上游源码。交叉配置将需要执行目标程序的可选探测标记为未通过。
- `output/images/glenda/` 是分架构暂存树。xtask 将每个程序和共享对象合成一个四片 FatELF，并将共享配置、脚本、许可证和正文各保存一次。内核另外负责核验启动授权和模块。
- `output/images/glenda-build.json` 包含源码、适配目录、接口、目标和 sysroot 摘要、动态依赖、入口、导入、重定位与陷入指令检查。实际编译和配置记录在每架构的 `build.log`、`busybox.log`、`configure.log`、`nginx.log`。工具链检查只覆盖构建产物。整机日志与网络证据需独立保留。
- `tests/native/check.sh` 覆盖 Rust 客户端、权限解析和四架构基础夹具。使用 `python3 tests/native/dynamic.py "$out/output/glenda/fat-aarch64"` 可单独运行用户态夹具。真实启动用仓库整机测试。

## 启动与授权

默认 `/init` 是动态 BusyBox 1.38.0，参数为 `/bin/busybox ash /etc/init.d/rcS`。脚本读取共享文件，核对配置并 exec 到 `/usr/sbin/nginx`。起始 UID 和 GID 均为 1000，FD 0、1、2 接串口，描述符上限为 128。Nginx 使用单 master、一个 worker、两个文件线程、epoll 和 eventfd。日志发往 stderr，PID 放在易失的 `/usr/local/nginx/logs/`。文档根目录为 `/usr/local/nginx/html/`，其中 `blocks.bin` 为 262181 字节，偏移 i 的内容为 i % 251。

启动时只读授权取自已批准的归档。路径均相对于归档根目录。

| 文件 | 内容 |
| --- | --- |
| `etc/glenda/argv`、`etc/glenda/env` | NUL 分隔的参数和环境项，末尾亦为 NUL |
| `etc/glenda/services` | `unix-v1` 加换行，请求 Unix 模块组 |
| `etc/glenda/listeners` | 单个精确地址端口加换行。允许 0.0.0.0 或 10.0.2.15，端口 1 至 65535。缺失则拒绝外部监听 |
| `etc/glenda/grants` | 可选，逐行减少授权。支持 `deny rt.threads`、`deny rt.ports`、`deny eventfd`、`deny unix.files` 等。唯一可用的本地时间域为 `clock-domain 1`，未知配置在启动前拒绝 |

## 单独生成测试根

```sh
sdk=$out/output/glenda
tools/native/make-root.sh "$sdk" "$out/shell" shell
tools/native/make-root.sh "$sdk" "$out/pthread" pthread
tools/native/make-root.sh "$sdk" "$out/tls" tls
tools/native/make-root.sh "$sdk" "$out/reuse" reuse
tools/native/make-root.sh "$sdk" "$out/ports" ports
tools/native/make-root.sh "$sdk" "$out/fork" fork
tools/native/make-root.sh "$sdk" "$out/limits" limits
tools/native/make-root.sh "$sdk" "$out/lifecycle" lifecycle
GLENDA_SENDFILE=on tools/native/make-root.sh "$sdk" "$out/transfer" system
tests/native/negative.sh "$sdk" "$out/negative"
```

每个新目录都需由 xtask 独立打包并随对应授权启动。`shell` 给出交互 ash，内置 26 个 BusyBox 命令。ash 执行外部命令时使用原生 fork 和 exec。tls 检查动态 TLS 分配、装载失败回滚与保留句柄。reuse 各做 160 次 join 和 detach，检查线程号、配额耗尽与再创建。ports 让 160 个新建线程依次领取子线程结果，核对初始线程持有的 Port 在其他选择器回收期间保持有效。`pthread` 检查 TLS、取消、独占 join、信号与事件计数。`fork` 检查受检构建、私有锁、显式登记和未知 DSO。应用恢复声明依赖构建检查及如实登记，自定义重建适配尚未开放。`limits` 检查不同退出机制、共享偏移和容量失败。测试用 `lifecycle` 启动原生监督进程，串口输入 r 请求重开日志，x 后接十进制 worker PID 与换行触发异常退出，q 或 t 分别请求优雅或立即停机。`GLENDA_SENDFILE=on` 的 F12 在文件服务一次持有两个打开对象，最多向套接字提交 64 KiB 的受控借用，只对已接受的前缀推进位置。

这些测试的范围为单机。同 ISA 跨节点迁移、撤离和跨节点传输需要独立环境与证据。

## 头文件和类型视图

`sysroot.py` 独立解开已核对摘要的 musl 1.2.6，逐架构重新安装上游头文件，核对最终目录只增加 `runtime/native/include` 的声明。用目标编译器静态断言 UnixError 的全部 131 个名字和数值并导出 `images/glenda-views.json`。其中保存目标机器、头文件摘要、关键公开类型的尺寸和对齐、选定字段偏移，并核验文件和等待服务采用的 stat、epoll_event、pollfd、iovec 与 timespec 视图。

## 单机回归

```sh
python3 -B tests/native/suite.py "$out/output/glenda" \
  --glenda "$GLENDA_XTASK" --report "$out/native-results" --measure
python3 -B tests/native/report.py "$out/native-results" > "$out/single.json"
```

提供构建出的 CLI 和尚未创建的报告目录。CLI 位于源码树外时可加 `--tree` 指定检出目录。默认包含原生读取、动态链接、TLS、线程、受检 fork、配额、Nginx 配置、交互 shell、master 生命周期、两种 HTTP 文件路径、热身后性能与授权否决。需要重跑单项时可重复指定 `--case`。脚本保留每次构建日志、测试日志、四架构证据和摘要，汇总到 `suite.json`。引导镜像及其签名材料仅放在各用例的临时子目录。

动态加载器保留一般调用入口及 0407 停点两处 Invoke。清单检查逐字节核对这两段汇编对应的目标文件、实际可执行段的陷入位置和动态符号 `__glenda_resume` 的恢复 PC。应用和探针中不得出现未解释的直接陷入。

## 静态 musl

同一套 SDK 从 libc 的相同目标文件生成共享库和静态归档。可单独编译静态程序，或直接使用构建产物中的探针。整机测试另需预先构建的 Glenda 命令、离线启动资源、mtools 和四架构 QEMU。下列命令从新的输出目录运行，最后一条只复核日志和暂存树。

```sh
sdk=$out/output/glenda
GLENDA_SYSROOT="$sdk/fat-aarch64/sysroot" tools/native/cc -static tests/native/static.c -o "$out/static-aarch64"
tools/native/make-root.sh "$sdk" "$out/static-root" static
python3 -B tests/native/static.py "$out/static-run" --sdk "$sdk" --glenda "$GLENDA_XTASK"
python3 -B tests/native/static.py "$out/static-run"
```

静态探针根只含四片 `/init` 和共享启动配置。签名覆盖的根必须同时声明 `etc/glenda/runtime` 为 `musl-static-v1`、`etc/glenda/services` 为 `unix-v1`，两行各带一个 LF。该授权只适用于 `/init`。链接器将 ET_EXEC 定位在 0x400000，禁止 PT_INTERP、PT_DYNAMIC。裁剪时保留普通符号表的全局函数 `__glenda_thread_start` 和 `__glenda_signal_start`，内核核验两者的可执行区间和 TLS 模板。静态运行时只可查询主映像。普通无声明静态程序沿用原有服务权限。默认 BusyBox 与 Nginx 仍使用动态加载。

## 跨目录重建

BusyBox 采用调用者的 `SOURCE_DATE_EPOCH`，未提供时使用固定源码包顶层目录的时间戳 `1778638909`，并将配置过程的时区固定为 UTC。Nginx 将编译器选项写入 `-V` 输出。构建脚本在解压后的源码树放入 Glenda 驱动和目标选项，以相对路径 `./glenda-tools/cc` 配置。驱动仍将 `--version` 交给实际的目标 Clang。构建清单另记工具版本和源码摘要。

要对照两个检出目录，使用相同源码版本、工具版本、源归档与时间戳设置。每个检出目录均从空的输出目录执行本文开头的构建和打包步骤。分别将两次构建根目录设置为 `first`、`second`，执行下列命令。

```sh
python3 -B tests/native/rootfs.py "$first/output" --compare "$second/output"
```

该命令先独立复核两个归档，再比较每片 BusyBox、Nginx、入口、shell、加载器和探针库、全部共享文件、最终 cpio、构建清单和类型视图。文件须逐字节相同，重复指定同一目录或指向同一文件不算两次构建。引导密钥、启动盘和仿真日志不在这项比较中。
