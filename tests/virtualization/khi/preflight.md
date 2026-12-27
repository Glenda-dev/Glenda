# Real entry, wake boundaries and in-flight detach

[Kernel placement, both backends](preflight-report.json) used the common RX
and linked-device recipe in [common.md](common.md), with instruction
counting. The 66068 responses on each backend gave FNV64
`4b846de79e1ece33`. The host recorded 5209 calls on VHE and 3636 on KHP1.

Before Accept, the adapter copied the delivered 416 bytes, rejected lengths
0 through 415 and eleven invalid fields, checked the unchanged context,
then opened the unmodified copy and original. The single-CPU probe checks
an invalid boot CPU number. Duplicate CPU entries remain a codec test.

A stale IPI observation triggered a real local signal before registration,
without sleeping. The timer arrived after registration while masked.
The final recall held 32 commands and 64 receipts. In eight further
rounds the producer suppressed the first kick, yielded, checked the
unchanged used cursor and retried. Duplicate and empty notifications
left all 256 completions unique. This tests intentional omission and
retry on a single CPU, without claiming physical interrupt loss.

While a read was still private, the adapter obtained the detach receipt
from Pending and checked Pending again, refused Forget, cancelled,
observed Cancelled twice, forgot it and verified Stale. The same running
binding and catalog remained. A second detach completed at Yield, dropping
the old sector. The monitor also quiesces these detaches on the sector
deadline or Leave.
