# Alpine A2/A3 客体探针

先按仓库流程生成对应 Mini 夹具。下列命令在宿主只做验证、交叉编译和 ELF 检查。

```sh
python3 tests/alpine/probe/build.py aarch64
python3 tests/alpine/probe/build.py riscv64
```

缓存完备时可加 `--offline`。构建复用 `tools/alpine/prepare_base.py` 固定的宿主 apk、发行签名和仓库索引，重新校验 Mini 发布签名，只信任 Mini 中的 Alpine 公钥。宿主 apk 验证索引及 musl-dev 包签名，并从该离线索引解析固定版本。头文件及启动文件来自 musl-dev，动态库来自同版本 Mini。输出位于 `target/alpine/<arch>/`，包括 `probe`、`probe-sysroot/` 及 `probe-evidence/`。构建记录不证明客体执行成功。

仅在首次启动前将 `probe` 以 0755 安装到独立测试盘的 `/usr/local/bin/probe`，再记录初始摘要。下列操作只在 Glenda 客体内执行。每轮选择 1 至 48 个 ASCII 字母、数字、连字符或下划线组成的新令牌，替换所有 TOKEN。

```sh
/usr/local/bin/probe info
/usr/local/bin/probe unix TOKEN
/usr/local/bin/probe store TOKEN
```

- `info` 检查会话、进程组、标准输入的终端属性和 `/proc/self`。
- `unix` 使用 `/tmp/glenda-TOKEN`，检查追加、父子共享偏移、写时复制、SIGUSR1 处理程序返回及信号掩码恢复、管道短读和 EOF、后台子进程终止与回收。
- `store` 要求 `/var/tmp/glenda-proof` 尚不存在。先创建旧文件，再将带空洞和用户扩展属性的新文件硬链接后改名覆盖旧文件，记录新旧 inode 与令牌，刷文件和目录并执行 sync，最后读回核对。崩溃原子性另由日志故障注入测试验证。

退出 PID 1 后保留并重新启动同一可写盘，不得在两次启动之间修改内容。第二次引导执行 `/usr/local/bin/probe check TOKEN`，只读校验原 inode、硬链接、属性、全部空洞和令牌。只有进程正常退出且标准输出出现对应的完整行 `GLENDA:PROBE PASS <command> TOKEN` 才算该命令通过，info 行不带令牌。失败输出为 `GLENDA:PROBE FAIL <step> errno=<n>`；errno 为零表示断言未满足且调用没有设置错误码。

`probe net` 检查 eth0、网关方向的源地址选择、UDP 和 TCP 环回双向收发、TCP 半关闭及 EOF。`probe dns` 只适用于[受控网络夹具](../network/README.md)，通过 musl 查询正例、NXDOMAIN、TCP 回退、缓存刷新和超时。这两个命令均不带令牌。
