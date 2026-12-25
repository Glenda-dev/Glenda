// Architectural SIPI reset entry. No BIOS calls, firmware stack or boot
// sector. All addresses here are offsets within the two reserved pages.
.section .text.secondary,"ax"
.global glenda_secondary
.code16
glenda_secondary:
    cli
    cld
    mov ax, cs
    mov ds, ax
    movzx ebx, ax
    shl ebx, 4
    lgdt [0x800]
    mov eax, cr0
    or eax, 1
    mov cr0, eax
    // Operand-size override, JMP FAR m16:32 through DS:0808.
    .byte 0x66, 0xff, 0x2e
    .short 0x808
.org glenda_secondary + 0x100
.code32
    mov ax, 16
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov eax, 0x620
    mov cr4, eax
    lea eax, [ebx+4096]
    mov cr3, eax
    mov ecx, 0xc0000080
    rdmsr
    or eax, 0x900
    wrmsr
    mov eax, cr0
    and eax, 0x9ffffff3
    or eax, 0x80010022
    mov cr0, eax
    // JMP FAR m16:32 through EBX+0810.
    .byte 0xff,0xab
    .long 0x810
.org glenda_secondary + 0x200
.code64
    jmp qword ptr [rbx+0x818]
.global glenda_reset_end
glenda_reset_end:
.text
.global glenda_secondary_high
glenda_secondary_high:
    // Claim the single-use high context before touching any stack.
    xor edi, edi
    xchg rdi, qword ptr [rip+glenda_ap_slot]
    test rdi,rdi
    jz glenda_ap_fault
    mov rax,[rdi+8]
    mov cr3,rax
    mov rsp,[rdi+24]
    xor ebp,ebp
    call glenda_ap_main
.global glenda_ap_fault
glenda_ap_fault:
    cli
1:  hlt
    jmp 1b
