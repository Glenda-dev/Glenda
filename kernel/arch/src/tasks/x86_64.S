// IF is masked at all CPL0 transitions. Only the kernel side of SWAPGS
// dereferences GS. Each CPU owns one pinned TSS and one live return frame.
.section .rodata,"a"
.balign 8
.global glenda_vectors
glenda_vectors:
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33
    .quad .Lvector\n
.endr
.Lmxcsr: .long 0x1f80
.text
.global glenda_spurious
glenda_spurious:
    iretq
.global glenda_task_run
glenda_task_run:
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15
    push rdi
    mov gs:[{rsp0}],rsp
    mov rax,cr3
    mov gs:[{kernel_cr3}],rax
    mov cr3,rsi
    mov ecx,0xc0000100
    mov rax,[rdi+{tls}]
    mov rdx,rax
    shr rdx,32
    wrmsr
    mov ecx,0xc0000102
    mov rax,[rdi+{gs}]
    mov rdx,rax
    shr rdx,32
    wrmsr
    mov eax,7
    xor edx,edx
    xrstor64 [rdi+{fp}]
    push 0x1b
    push qword ptr [rdi+32]
    push qword ptr [rdi+{flags}]
    push 0x23
    push qword ptr [rdi+{pc}]
    mov rax,[rdi]
    mov rcx,[rdi+8]
    mov rdx,[rdi+16]
    mov rbx,[rdi+24]
    mov rbp,[rdi+40]
    mov rsi,[rdi+48]
    .irp n,8,9,10,11,12,13,14,15
    mov r\n,[rdi+8*\n]
    .endr
    mov rdi,[rdi+56]
    swapgs
    iretq

.global glenda_syscall
glenda_syscall:
    swapgs
    lfence
    mov gs:[{user_sp}],rsp
    mov rsp,gs:[{rsp0}]
    push 0x1b
    push qword ptr gs:[{user_sp}]
    push r11
    push 0x23
    push rcx
    push 0
    push 256
    jmp .Lsave

.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33
.Lvector\n:
    .if (\n!=8)&&(\n!=10)&&(\n!=11)&&(\n!=12)&&(\n!=13)&&(\n!=14)&&(\n!=17)&&(\n!=21)&&(\n!=29)&&(\n!=30)
    push 0
    .endif
    push \n
    jmp .Lcommon
.endr
.Lcommon:
    // Both exception forms have vector and error words before RIP, CS.
    test byte ptr [rsp+24],3
    jz .Lsave
    swapgs
    lfence
.Lsave:
    cld
    .irp reg,r15,r14,r13,r12,r11,r10,r9,r8,rdi,rsi,rbp,0,rbx,rdx,rcx,rax
    push \reg
    .endr
    test byte ptr [rsp+152],3
    jz .Lkernel
    mov rax,gs:[{kernel_cr3}]
    mov cr3,rax
    mov rbx,[rsp+184]
    mov rax,[rsp+168]
    mov [rsp+32],rax
    mov rsi,rsp
    mov rdi,rbx
    mov ecx,16
    rep movsq
    mov rax,[rsp+144]
    mov [rbx+{pc}],rax
    mov rax,[rsp+160]
    mov [rbx+{flags}],rax
    mov eax,7
    xor edx,edx
    xsave64 [rbx+{fp}]
    fninit
    ldmxcsr [rip+.Lmxcsr]
    mov ecx,0xc0000100
    rdmsr
    shl rdx,32
    or rax,rdx
    mov [rbx+{tls}],rax
    mov ecx,0xc0000102
    rdmsr
    shl rdx,32
    or rax,rdx
    mov [rbx+{gs}],rax
    xor eax,eax
    mov fs,ax
    mov rax,[rsp+128]
    xor edx,edx
    cmp eax,14
    jne .Lret
    mov rdx,[rsp+136]
    shl rdx,8
    or rax,rdx
    mov rdx,cr2
.Lret:
    add rsp,192
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret
.Lkernel:
    mov rbx,rsp
    mov rdi,[rbx+128]
    and rsp,-16
    cmp edi,32
    je .Lirq
    cmp edi,33
    jne .Lfatal
.Lirq:
    call glenda_x86_irq
    mov rsp,rbx
    pop rax
    pop rcx
    pop rdx
    pop rbx
    add rsp,8
    .irp reg,rbp,rsi,rdi,r8,r9,r10,r11,r12,r13,r14,r15
    pop \reg
    .endr
    add rsp,16
    iretq
.Lfatal:
    mov rsi,[rbx+144]
    mov rdx,cr2
    call glenda_fault
    ud2
