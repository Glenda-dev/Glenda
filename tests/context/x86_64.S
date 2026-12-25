// The AMD64 SysV ABI makes all 16 XMM registers caller-saved. Preserve
// the caller's MXCSR control word while testing every register across
// sched_yield and a real asynchronous signal return.
.macro load_state base
.irp num,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    movdqu 16*\num(\base), %xmm\num
.endr
    ldmxcsr 256(\base)
.endm

.text
.globl exercise
.type exercise,@function
exercise:
    subq $8, %rsp
    stmxcsr (%rsp)
    load_state %rdi
    testl %edx, %edx
    jnz 1f
    movl $24, %eax
    syscall
    jmp 3f
1:
    xorl %eax, %eax
2:
    incq %rax
    cmpl $0, caught(%rip)
    jne 3f
    testl %eax, %eax
    jns 2b
3:
.irp num,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    movdqu %xmm\num, 16*\num(%rsi)
.endr
    stmxcsr 256(%rsi)
    ldmxcsr (%rsp)
    addq $8, %rsp
    ret
.size exercise,.-exercise

.globl overwrite
.type overwrite,@function
overwrite:
    leaq poison(%rip), %rax
    load_state %rax
    movl %edi, caught(%rip)
    ret
.size overwrite,.-overwrite
.section .note.GNU-stack,"",@progbits
