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
    .macro invoke handle, method, arg0, arg1, arg2, status, out0, out1, num=0x474c0001
    mov rdi,\handle
    mov rsi,\method
    mov rdx,\arg0
    mov r10,\arg1
    mov r8,\arg2
    xor r9d,r9d
    mov eax,\num
    syscall
    expect rdi,\status
    expect rsi,\out0
    expect rdx,\out1
    .endm
    mov r12,r10
    mov r13,[r12+264]
    expect rdi,0x42
    word r12,296,0
    word r12,328,0
    word r12,376,0
    mov ebp,0x22
    invoke 0x42,1,0,0,0,0,2,1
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
    add r14,128
    add r15,128
    submit 18,1,2,-13,0
    invoke r13,0x511,1,2,0,0,2,2
    word r12,72,2
    jmp .Lok

.global glenda_receiver_fixture
glenda_receiver_fixture:
    mov r12,r10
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
