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
    la.local $t0, descriptor
    li.w $t1, 200000000
    st.d $t0, $a0, 8
start:
    beqz $a1, 1f
    ld.w $t0, $zero, 0
1:  addi.w $t1, $t1, -1
    bnez $t1, 1b
commit:
    move $a0, $zero
    jr $ra
.long SIG
.globl abort_ip
.hidden abort_ip
abort_ip:
    li.w $a0, 1
    jr $ra
.size critical, .-critical
.section .note.GNU-stack,"",@progbits
