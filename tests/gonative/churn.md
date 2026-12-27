# Go 线程退出和 g0 栈复用

在四架构静态 go-smp-v1 测试根中，把每片 init 用下面的命令构建。镜像的运行时和服务分别选择 go-smp-v1 与 unix-v1，启动环境提供 GLENDA_NCPU。

~~~sh
python3 tools/gonative/build.py --smp "$arch" ./tests/gonative/churn "$root/$arch/init"
python3 -B tests/gonative/churn.py --image "$image" --cpus 1 2 4 8 --report "$report"
python3 -B tests/gonative/churn.py --replay "$report"
python3 -B tests/gonative/churn_test.py "$report"/*.log
~~~

已有真实引导日志可直接用 `churn.py --inspect ARCH-N-boot.log` 和 `churn_test.py ARCH-N-boot.log`。两者都支持多个文件。旧镜像缺少逐线程终态或完整的应用线程号，限用 `--legacy-audit` 做顺序统计，结果为 `certified=false`，不会进入验收报告。对应反例用 `churn_test.py --legacy`。

主 goroutine 留在初始线程。128 个工作 goroutine 逐个锁住操作系统线程，发送逻辑号，返回时故意保持锁定，使 Go 终止对应的 M。应用逐一向 Threads.status 确认回收后输出全部线程号。接收次序必须能嵌入各线程的启动至回收区间，线程实际退出次序允许不同。

内核在分离线程达到 REAPED 且未释放线程锁时记录 reaped。逐项核对准备时的逻辑号、栈范围和 RX，随后检查原有成功 exit 行。旧线程的回收和退出记录都必须早于复用。槽位复用时逻辑号增加当前执行槽容量 64。只统计完整复用同一段 16 KiB 的 g0 栈，拒绝部分重叠。栈与 RX 可以交叉复用，successor_before_reuse 仅统计复用栈时旧槽位已有后继的次数。应用退出会一并收尾仍存活的调度器线程，验收只对 128 个工作线程要求逐个回收。

反例在真实日志的内存副本上测试缺行、重复、换序、错误绑定、部分重叠、过早复用和应用号不匹配。重放会复核源文件、日志散列及报告一致性。日志内部一致性无法独立认证镜像来源。
