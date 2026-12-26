#include "abi.h"
/* Install the descriptor immediately before the restartable interval.
 * mode=0 spins until preempted or until the bounded loop expires.
 * mode=1 faults synchronously and tests the saved signal context. */
.section __rseq_cs,"aw"
.balign 32
descriptor:
.long 0, 0
.quad start, commit-start, abort_ip
.text
.globl critical
.type critical,@function
critical:
    leaq descriptor(%rip), %rax
    movl $200000000, %ecx
    movq %rax, 8(%rdi)
start:
    testl %esi, %esi
    jz 1f
    xor %eax, %eax
    movl (%rax), %eax
1:  decl %ecx
    jnz 1b
commit:
    xorl %eax, %eax
    ret
.long SIG
.globl abort_ip
.hidden abort_ip
abort_ip:
    movl $1, %eax
    ret
.size critical,.-critical
.section .note.GNU-stack,"",@progbits
