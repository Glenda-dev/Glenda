#include "abi.h"
.section __rseq_cs,"aw"
.balign 32
descriptor:
.long 0, 0
.quad start, commit-start, abort_ip
.text
.globl critical
.type critical,%function
critical:
    adr x2, descriptor
    mov w3, #0x10000000
    str x2, [x0, #8]
start:
    cbz w1, 1f
    mov x2, xzr
    ldr w2, [x2]
1:  subs w3, w3, #1
    b.ne 1b
commit:
    mov w0, #0
    ret
.long SIG
.globl abort_ip
.hidden abort_ip
abort_ip:
    mov w0, #1
    ret
.size critical, .-critical
.section .note.GNU-stack,"",%progbits
