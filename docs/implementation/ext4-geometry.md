# ext4 卷几何与恢复边界

原始设备窗口必须包含完整的双块组，每组 32768 个 4 KiB 块。最小窗口为 256 MiB，最大为 8 GiB，恰好用一个 4 KiB 描述符块表示最多 64 个组。分页设备仍仅接收由上层划定的 224 MiB 分区，最后一组可以不满。256 MiB 和分页卷每组 32768 个 inode，其余卷每组 8192 个 inode。所有 inode 均为 256 字节。

设备配置中的容量提示只用于申请窗口。内核检查实际授权内存大小、地址对齐、地址上限和设备协商结果。系统服务核算整个窗口及其附加开销。驱动独立检查 DMA 边界和队列分离。容量不符时禁止加载卷。文件系统和存储服务使用[共用几何规则](../../services/storage/storage/profile/layout.go)，保留所有位图、inode 表和 sparse_super 备份。

## 日志定位

1. 先核对窗口、特性、块数和超级块 CRC32C。按[超级块格式](https://www.kernel.org/doc/html/latest/filesystems/ext4/super.html)读取保留 GDT 块数。第零组依次包含超级块、一个描述符块、保留 GDT、两张块位图和两张 inode 位图。因此 inode 表首块为保留数加 6。验证[组描述符](https://www.kernel.org/doc/html/latest/filesystems/ext4/group_descr.html)的位置与校验和后，才读取第 8 个 inode。
2. 从超级块的 s_jnl_blocks 副本提取候选位置，交叉核对 inode 8 校验和、完整 i_block、长度、extent 头、逻辑起点及高位。只接受单个已初始化的 4096 块 extent。要求日志范围位于授权窗口内，与各组保留区分离，且相应块位图已分配全部日志块。检查 JBD2 超级块和 UUID 后才允许恢复写入。
3. 恢复成功后，常驻服务和每个分页挂载各自保存已验证的块数、表位置和日志位置。重读旧超级块和重放已提交的 home 块时再次比对原有位置。异步游标保存数值位置，恢复时不再解析可能处于中间状态的卷。直接调用原始字节切片的宿主测试接口没有跨调用挂载句柄，每次提交都校验当前借用的卷。
4. 日志块的分配状态在整个事务中不变。断电时，其他块的位图和描述符可能来自不同的写入阶段，因此恢复前只检查日志分配位。可写分配器继续使用原有的完整位图检查。

保留现有的可信装载契约。制卷和装载方负责独占设备与文件系统所有权一致性检查。CRC 能发现损坏，无法认证来源，也无法证明所有文件之间的块所有权。容量查表无法区分同一容量的不同 resize 预留和日志位置。单独读取 journal inode 则可能把损坏指针当作恢复地址。这里要求两份独立校验的记录一致，无需新增启动参数或更改磁盘格式。

## 验证

```sh
go test -count=1 ./services/storage/storage/... ./services/fs/ext4/guest ./services/management/system/guest ./tests/guestjournal
for arch in x86_64 aarch64 riscv64 loongarch64
do
    python3 -B tests/platform/geometry.py --arch "$arch" --image "$image" --report "$out-$arch"
    python3 -B tests/platform/geometry.py --replay "$out-$arch"
done
```

[四架构访客测试](../../tests/platform/geometry.py)创建临时 768 MiB 卷，指定 resize 预留和第 10000 块日志，检查设备容量、两次提交、11 个屏障、完整卸载、离线文件系统检查及文件读回。RV64 和 ARM64 走异步中断并核对日志头地址、票号与两次五阶段续接，x86_64 和 LoongArch64 验证默认轮询。重放时再解析保存的超级块、组描述符中的表地址和日志 inode 区段。宿主端另测分页卷移动日志、原容量组、大卷边界、日志重放和无效布局拒绝。同步写入字节基准使用包含日志备份和元数据校验和的夹具，由引入游标前的同步写入器重新生成。
