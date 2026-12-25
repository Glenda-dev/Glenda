.text
.global glenda_native_enter
glenda_native_enter:
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov r9, rcx
    mov r8, rdx
    mov ecx, 0xc0000100
    rdmsr
    push rax
    push rdx
    mov [rip + glenda_native_saved_sp], rsp
    mov rdx, rsi
    shr rdx, 32
    mov eax, esi
    wrmsr
    test r9, r9
    jnz glenda_native_resume
    mov rsp, rdi
    mov rdi, [r8]
    mov rsi, [r8+8]
    mov rdx, [r8+16]
    mov rcx, [r8+24]
    .irp r,eax,ebx,ebp,r8d,r9d,r10d,r11d,r12d,r13d,r14d,r15d
    xor \r, \r
    .endr
    cld
    jmp glenda_native_start

.global glenda_native_start
glenda_native_start:
    mov r8, rsp
    call glenda_native_body
    ud2

.global glenda_native_leave
glenda_native_leave:
    mov rsp, [rip + glenda_native_saved_sp]
    mov qword ptr [rip + glenda_native_saved_sp], 0
    mov ecx, 0xc0000100
    pop rdx
    pop rax
    wrmsr
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret

.global glenda_native_pause
glenda_native_pause:
    sub rsp, 8
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov [rdi], rsp
    jmp glenda_native_leave

glenda_native_resume:
    mov rsp, r9
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    add rsp, 8
    ret
