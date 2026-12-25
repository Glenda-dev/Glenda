.section .text.user_fixture,"ax"
.balign 4096
.global glenda_user_fixture
glenda_user_fixture:
    .macro expect reg, value
    cmp \reg,\value
    jne .Lfail
    .endm
    .macro word base, offset, value
    cmp qword ptr [\base+\offset],\value
    jne .Lfail
    .endm
    .macro invoke handle, method, arg0, arg1, arg2, status, out0, out1, num=0x474c0001, arg3=0
    mov rdi,\handle
    mov rsi,\method
    mov rdx,\arg0
    mov r10,\arg1
    mov r8,\arg2
    mov r9,\arg3
    mov eax,\num
    syscall
    expect rax,\status
    expect rdx,\out0
    expect r8,\out1
    .endm
    mov r12,rcx
    mov r13,[r12+264]
    expect rdi,0x42
    word r12,296,0
    word r12,328,0
    word r12,376,0
    mov ebp,0x22
    // Keep the first Query independent of the fixture's Invoke macro.
    mov edi,0x42
    mov esi,1
    xor edx,edx
    xor r10d,r10d
    xor r8d,r8d
    xor r9d,r9d
    mov eax,0x474c0001
    syscall
.global glenda_user_query_return
glenda_user_query_return:
    expect rax,0
    expect rdx,2
    expect r8,1
    mov rax,{timer_page}
    mov ecx,0x1000000
.Lwait:
    cmp qword ptr [rax],0
    jne .Lready
    dec ecx
    jnz .Lwait
    jmp .Lfail
.Lready:
    word rax,0,1
    mov rax,{rx_page}
    sub rax,8
.global glenda_user_write_rx
glenda_user_write_rx:
    mov [rax+8],rbx
    mov rax,{kernel}
    sub rax,8
.global glenda_user_read_kernel
glenda_user_read_kernel:
    mov rbx,[rax+8]
    expect rbp,0x22
    invoke 0x42,1,0,0,0,-1,0,0,0
    invoke 0x42,255,0,0,0,-2,0,0
    invoke 5,1,0,0,0,-3,0,0
    invoke 0x42,0x101,0,0,0,-4,0,0
    invoke 0x42,0x203,0,0,0,-5,0,0
    invoke 0x42,4,0,0,0,0,0,0
    invoke 0x42,1,0,0,0,-3,0,0
    .macro submit cookie,first,head,status,value
    mov qword ptr [r14],0x46
    mov qword ptr [r14+8],\cookie
    mov dword ptr [r14+40],3
    mov word ptr [r14+44],2
    mov word ptr [r14+64],0x6261
    invoke r13,0x510,1,\first,1,0,1,\head
    expect rbp,0x22
    word r12,64,\head
    .if \first
    invoke r13,0x512,1,\cookie,0,0,0,0
    .endif
    word r12,128,\head
    word r15,0,\cookie
    word r15,8,\status
    word r15,16,0
    word r15,24,\value
    word r15,32,\head
    word r15,40,0
    word r15,48,1
    .endm
    mov r14,[r12+40]
    add r14,2048
    lea r15,[r12+2048]
    submit 17,0,1,0,2
    mov rbx,[r12+56]
    invoke rbx,0x702,0,0,0,0,1,2
    invoke rbx,0x703,2,1,0,0,1,2
    invoke rbx,0x703,2,1,0,-11,0,0
    invoke r13,0x511,1,1,0,0,1,1
    word r12,72,1
    test dword ptr [r12+32],256
    jz .Lqueued
    invoke 0x46,0x60f,7,11,22,0,0,66,0x474c0001,33
    word r12,192,2
    invoke 0x46,0x60f,7,11,22,-16,3,2,0x474c0001,33
    invoke 0x46,0x60f,7,11,22,-10,0,0,0x474c0001,33
    invoke r13,0x517,1,3,0,-11,0,0
    invoke r13,0x517,1,3,1,-12,0,0
    invoke r13,0x518,1,3,0,0,0,0
    invoke r13,0x517,1,3,-1,0,0,66
    invoke r13,0x517,1,3,0,-6,0,0
    invoke rbx,0x702,0,0,0,0,1,3
    expect rbp,0x22
    word r12,64,1
    word r12,72,1
    word r12,128,1
    word r12,192,3
    invoke 0x49,0x60d,3,10,20,0,0,30,0x474c0001,41
    word r12,192,3
    invoke 0x49,0x60d,3,10,20,-16,41,1,0x474c0001,41
    invoke 0x46,0x60f,7,11,22,-10,0,0,0x474c0001,33
    invoke r13,0x517,1,41,0,-6,0,0
    invoke r13,0x515,1,41,0,-11,0,0
    invoke r13,0x515,1,41,1,-12,0,0
    invoke r13,0x516,1,41,0,0,0,0
    invoke r13,0x515,1,41,-1,0,0,30
    invoke r13,0x515,1,41,0,-6,0,0
    invoke rbx,0x702,0,0,0,0,1,4
    word r12,64,1
    word r12,72,1
    word r12,128,1
    word r12,192,4
    .if {rounds}
    .macro send_bench op, extra, count
    mov ebx,\count
8:
    invoke 0x49,\op,3,10,20,0,0,30,0x474c0001,\extra
    dec ebx
    jnz 8b
    .endm
    send_bench 0x60d,41,{rounds}
    send_bench 0x60f,0,2*{rounds}
    send_bench 0x60d,41,{rounds}
    word r12,64,1
    word r12,72,1
    word r12,128,1
    word r12,192,4
    .endif
.Lqueued:
    add r14,128
    add r15,128
    submit 18,1,2,-13,0
    invoke r13,0x511,1,2,0,0,2,2
    word r12,72,2
    jmp .Lok

.global glenda_receiver_fixture
glenda_receiver_fixture:
    mov r12,rcx
    mov r13,[r12+264]
    expect rdi,0x47
    mov r14,rdi
    expect rbp,0
    word r12,312,3
    invoke r14,0x601,1,0,0,0,1,0
    add r12,1056
    mov r15,[r12]
    test r15,r15
    jz .Lfail
    word r12,8,0
    word r12,24,2
    word r12,32,3
    word r12,40,2
    word r12,48,1
    word r12,64,0x6261
    mov ebp,0x33
    invoke r14,0x602,r15,0,2,0,0,0
    invoke r14,0x602,r15,0,2,-6,0,0
    test dword ptr [r12-1024],256
    jz .Lok
    .macro receive_call id
    invoke r14,0x615,-1,0,0,0,\id,7
    expect rbp,0x33
    cmp dword ptr [r12-24],0x615
    jne .Lfail
    cmp dword ptr [r12-20],0x10080
    jne .Lfail
    word r12, 0, \id
    word r12, 8, 0
    word r12, 16, 2
    word r12, 24, 1
    word r12, 32, 0x1001
    word r12, 40, 1
    word r12, 48, 0x1003
    word r12, 56, 1
    word r12, 64, 7
    word r12, 72, 11
    word r12, 80, 22
    word r12, 88, 33
    mov r15,[r12]
    .if \id == 3
    mov rax,{timer_page}
.Lcall_irq:
    cmp qword ptr [rax],0
    je .Lcall_irq
    invoke r14,0x603,r15,0,0,0,1,-1
    .endif
    mov rdi,r14
    mov esi,0x602
    mov rdx,r15
    xor r10d,r10d
    mov r8,[r12+72]
    add r8,[r12+80]
    add r8,[r12+88]
    xor r9d,r9d
    mov eax,0x474c0001
    syscall
    test rax,rax
    jnz .Lfail
    invoke r14,0x602,r15,0,66,-6,0,0
    .endm
    receive_call 2
    receive_call 3
    .macro receive_short id
    mov rdi,r14
    mov esi,0x60e
    mov rdx,-1
    xor r10d,r10d
    xor r8d,r8d
    xor r9d,r9d
    mov eax,0x474c0001
    syscall
    .if \id == 4
    .global glenda_user_short_return
glenda_user_short_return:
    .endif
    expect rax,0
    expect rdx,9
    expect r8,\id
    expect rdi,3
    expect rsi,10
    expect r10,20
    mov r15,r8
    lea rbx,[rsi+r10]
    // Short may not overwrite the last Call control record.
    word r12,0,3
    word r12,88,33
    .if \id == 5
    mov rax,{timer_page}
.Lshort_irq:
    cmp qword ptr [rax],2
    jne .Lshort_irq
    invoke r14,0x603,r15,0,0,0,1,-1
    .endif
    invoke r14,0x602,r15,0,rbx,0,0,0
    invoke r14,0x602,r15,0,30,-6,0,0
    .endm
    receive_short 4
    receive_short 5
    .if {rounds}
    .macro serve_bench op,count
    mov ebx,\count
8:
    inc r15
    mov rdi,r14
    mov esi,\op
    mov rdx,-1
    xor r10d,r10d
    xor r8d,r8d
    xor r9d,r9d
    mov eax,0x474c0001
    syscall
    expect rax,0
    .if \op == 0x60e
    expect rdx,9
    expect r8,r15
    expect rdi,3
    lea r8,[rsi+r10]
    .else
    expect rdx,r15
    expect r8,3
    word r12,8,9
    mov r8,[r12+72]
    add r8,[r12+80]
    .endif
    invoke r14,0x602,r15,0,r8,0,0,0
    dec ebx
    jnz 8b
    .endm
    serve_bench 0x60e,{rounds}
    serve_bench 0x615,2*{rounds}
    serve_bench 0x60e,{rounds}
    .endif
    invoke r14,0x615,-1,0,0,-11,0,0
.Lok:
    xor edx,edx
    jmp .Lexit
.Lfail:
    mov edx,1
.Lexit:
    mov rdi,r13
    mov esi,0x526
    xor r10d,r10d
    xor r8d,r8d
    xor r9d,r9d
    mov eax,0x474c0001
    syscall
    ud2
