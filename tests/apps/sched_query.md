# Linux 普通调度查询

这个版本只有普通分时策略。已有的 sched_getparam 返回一个 32 位零值，新增 sched_getscheduler 返回 SCHED_OTHER。两者与 sched_rr_get_interval、sched_getattr 都按 Linux 的有符号 32 位 PID 解释首参，0 代表当前线程。正 PID 沿用 UnixProcess.17 的可见性检查。root 可见所有任务，非 root 可见真实 UID 相同的任务。不可见任务与已回收任务均返回 ESRCH。Linux 对照环境允许普通用户读取 root 的 PID 1 的这些字段，Glenda 保留更严格的隔离。

sched_get_priority_min 和 sched_get_priority_max 查询 Linux ABI 的取值范围。FIFO 与 RR 为 1 至 99，OTHER、BATCH、IDLE、DEADLINE 和 EXT 为 0，未知编号返回 EINVAL。知道这些数值不代表能创建实时任务。sched_setscheduler、sched_setparam、sched_setattr 仍为 ENOSYS。本次没有改动权限、绑核、计时器、调度器或 W^X 策略。

普通轮换周期报告 10 ms。三种 ISA 在 kernel/arch/src/resident.rs 共用 hz/100 的运行预算，ARM64 使用 CNTP_CVAL，RV64 使用 SBI TIME，AMD64 使用 TSC deadline 或本地 APIC。计时器陷阱进入 services/persona/linux/guest/entry.go 的操作 3，由 process.go 从可运行集合轮换。系统调用不会刷新预算，阻塞、主动让出或中断延迟都可能使实际运行时长不同。4 字节参数和 16 字节 timespec 均使用现有用户态写入检查。sched_getparam 的空指针为 EINVAL，sched_rr_get_interval 对存在的任务和空指针返回 EFAULT。

sched_getattr 的 flags 必须为零，目标地址不能为空。size 可取 48 至 4096，已知结构为 56 字节。返回头长度等于 size 与 56 的较小值，扩展尾部清零。普通任务没有 nice 偏移、实时优先级或期限，sched_runtime 报告同一 10 ms 预算。未定制的利用率范围为 0 至 1024。这个读取接口不会建立期限或调整任何任务属性。

## 复验

宿主使用非 root 账号、普通调度策略、4 KiB 页，且 PID 1 属于另一个 UID。Linux 参考环境需要支持 SCHED_EXT 范围查询。来宾使用已有 Alpine 根卷和动态探针 sysroot。每个架构都会创建独立写层，签名安装 util-linux-misc 并实测 chrt，测试完成后清理临时盘。最后一行是脱敏 JSON。运行依赖现有的离线构建缓存和 Alpine 3.25 main 网络源。

```sh
set -eu
work=$(mktemp -d)
cc -Wall -Wextra -Werror -pthread tests/apps/sched_query.c -o "$work/ref"
"$work/ref"
cargo xtask --offline media aarch64-alpine riscv64-alpine x86_64-alpine
for arch in aarch64 riscv64 x86_64
do
  python3 -B tests/apps/sched_query.py "$arch" target/image/glenda-alpine/release/universal
done
rm "$work/ref"
rmdir "$work"
```

差分覆盖同一线程、另一存活线程、退出线程、活子进程、已退出未回收子进程和已回收 PID。还检查负 PID、未知策略、只读与跨页缓冲区、结构末尾哨兵和空指针错误顺序。宿主普通任务的轮换周期实测 2 ms，探针分别检查时间格式与来宾真实预算。来宾降权后尝试查询原 root 父任务，另检查写操作均未实现。

## 兼容性复测

未改动的 G28 在 ARM64 运行 chrt -p 时返回 Function not implemented，chrt -m 的七项策略都无法读出范围。基于 54a1641 的首次实验补齐传统读取接口后，自写探针通过，chrt -p 仍失败。来宾原始调用跟踪定位到 AArch64 的 275 号调用返回 -38。这是实现 sched_getattr 的直接依据。

[脱敏记录](sched_query.json) 对应 54a1641 隔离副本加本次 persona 修改，使用统一镜像和 Alpine 3.25 签名包。工具本身调用 sched_getattr 和优先级边界查询，其余接口由动态探针覆盖。AMD64 在隔离目录使用 GLENDA_X86_HOST 指向已准备好的 QEMU 和 OVMF 工具目录。软件源会更新，若 chrt 的实现或策略列表变化，应重新核对跟踪。
