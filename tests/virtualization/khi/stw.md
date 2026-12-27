# KHP1 monitor suspension at real carrier entries

[Kernel placement with the common KHP1 and linked devices](stw-report.json)
used the image recipe in [common.md](common.md). The handoff parser was
rerun on both hash-checked raw logs. TCG instruction counting is functional
evidence only.

The runtime owns the LLGo monitor permit. On each activation it suspends
the monitor and stops its mutator, scans the parked executor frame and
retains a typed link to the first expected permit number. The initial
placeholder becomes unreachable on the first collection. IRQ slices
return to the pinned supervisor stack while the monitor remains stopped.
The completion cannot start a callback or resume the executor until its
mutator is released. The consumed record then checks the permit range
against the IRQ count. External thread fault handling uses the same path.

The hosted run recorded 3135 activations, 54 IRQs and 3189 permits.
25 samples landed in task B's arithmetic loop. Retirement released both
managed objects, rejected an old completion and denied access and re-entry
on the retired registration. Both backends produced the same 66068 KHI
responses by digest. These checks cover Glenda's typed monitor heap on
one CPU. They do not demonstrate a multi-CPU stop, general Go heap
collection or physical hot removal.
