.intel_syntax noprefix
.text
wrgsbase r8
mov r13,[0x300000]
mov r9,gs:[0]
mov r10,fs:[0]
vmovq xmm0,rdi
vinsertf128 ymm0,ymm0,xmm0,1
syscall
1: pause
jmp 1b
.org 64
vextractf128 xmm1,ymm0,1
vmovq rax,xmm1
mov r12,gs:[0]
syscall
ud2
.org 128
mov r13,[0x300000]
syscall
ud2
