# Alpine 应用实测

在仓库根目录运行。需要已准备好的两份 `target/alpine/<arch>/system.ext4` 及其清单、动态网络探针、`target/bench/half-trial/` 通用引导镜像、QEMU 和固件。宿主须能访问 Alpine 公网仓库，使用 Python 3.11 或以上、debugfs、e2fsck。将亲和性调整到可用 CPU，每次使用新的目录名。

```sh
taskset -c 28 python3 -B tests/apps/run.py trial-1
taskset -c 28 python3 -B tests/apps/run.py sqlite-1 --arch aarch64 --apps sqlite
```

程序逐架构克隆并核对系统根卷。启动前只在副本配置 DNS 和网络探针。来宾通过 virtio-net、QEMU 用户网络及 TLS 访问 Alpine v3.25 main。使用来宾内的 apk 和原有签名密钥执行更新、索引验签、依赖解析和安装。应用版本随仓库变化。curl 和 GNU Wget 分别再次获取的索引必须与首次验签的缓存副本逐字节一致，仓库轮换也可能导致该项失败。

- jq 对订单数据求和并查找数量最大的记录。
- bzip2 压缩订单，检查归档并解压比对。
- SQLite 提交两行、回滚删除，核对聚合结果和完整性。
- curl 和 GNU Wget 各自通过 HTTPS 下载同一架构的索引并核对 SHA-256。
- Lua 5.5 从磁盘读取订单并计算总数。
- Git 本地提交订单文件，读取 HEAD 内容并检查对象库。

每次引导均检查应用输出、命令状态和正常关机。关机后执行只读文件系统检查，核对 apk 数据库中的架构与版本、程序 ELF 架构与 musl 路径、数据文件。第二次引导复用同一写层，不再安装或写入初始订单。

`target/apps-work/<目录名>/<架构>/` 内保留私有根卷、启动参数、串口、逐命令返回值、卷检查和 `report.json`。这些文件仅供本地诊断，根卷含测试账户。报告中 enosys 按启动阶段与系统调用号统计，应用若自行回退成功仍须查看该字段。测试结论仅覆盖实际执行的操作。

## 事件接口

使用已授权 UnixFiles 34–37 的构建并准备两个架构的 probe-sysroot。以下用例将动态 musl 测试程序预置到独立根卷副本，检查非阻塞事件计数器、超时、子进程写入唤醒、64 位用户数据和管道边沿重置。与上面的 apk 用例分开计数。

```sh
taskset -c 28 python3 -B tests/apps/events.py event1 --image "$IMAGE"
taskset -c 28 python3 -B tests/apps/run.py curl-1 --image "$IMAGE" --apps curl
```
