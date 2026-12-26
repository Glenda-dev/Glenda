#include "abi.h"
.section __rseq_cs,"aw"
.balign 32
descriptor:
.long 0, 0
.quad start, commit-start, abort_ip
.text
.globl critical
.type critical,@function
critical:
    lla t0, descriptor
    li t1, 200000000
    sd t0, 8(a0)
start:
    beqz a1, 1f
    lw t0, 0(zero)
1:  addi t1, t1, -1
    bnez t1, 1b
commit:
    li a0, 0
    ret
.balign 4
.long SIG
.globl abort_ip
.hidden abort_ip
abort_ip:
    li a0, 1
    ret
.size critical, .-critical
.section .note.GNU-stack,"",@progbits
