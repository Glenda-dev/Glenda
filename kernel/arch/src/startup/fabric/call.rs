//! Switch to the registered fixed stack and pass four ABI arguments.
//! The approved profile addresses its one TLS slot relative to GMS1.
#[unsafe(naked)]
pub(super) unsafe extern "C" fn call(pc: u64, sp: u64, args: *const u64) -> u64 {
    #[cfg(target_arch = "aarch64")]
    core::arch::naked_asm!(
        "stp x19,x30,[sp,#-16]!",
        "mov x19,sp",
        "mov x16,x0",
        "mov sp,x1",
        "ldp x0,x1,[x2]",
        "ldp x2,x3,[x2,#16]",
        "blr x16",
        "mov sp,x19",
        "ldp x19,x30,[sp],#16",
        "ret"
    );
    #[cfg(target_arch = "riscv64")]
    core::arch::naked_asm!(
        "addi sp,sp,-16",
        "sd ra,0(sp)",
        "sd s0,8(sp)",
        "mv s0,sp",
        "mv t0,a0",
        "mv sp,a1",
        "ld a0,0(a2)",
        "ld a1,8(a2)",
        "ld a3,24(a2)",
        "ld a2,16(a2)",
        "jalr ra,t0,0",
        "mv sp,s0",
        "ld ra,0(sp)",
        "ld s0,8(sp)",
        "addi sp,sp,16",
        "ret"
    );
    #[cfg(target_arch = "loongarch64")]
    core::arch::naked_asm!(
        "addi.d $sp,$sp,-16",
        "st.d $ra,$sp,0",
        "st.d $s0,$sp,8",
        "move $s0,$sp",
        "move $t0,$a0",
        "move $sp,$a1",
        "ld.d $a0,$a2,0",
        "ld.d $a1,$a2,8",
        "ld.d $a3,$a2,24",
        "ld.d $a2,$a2,16",
        "jirl $ra,$t0,0",
        "move $sp,$s0",
        "ld.d $ra,$sp,0",
        "ld.d $s0,$sp,8",
        "addi.d $sp,$sp,16",
        "jr $ra"
    );
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "push rbp",
        "mov rbp,rsp",
        "mov rsp,rsi",
        "mov rax,rdi",
        "mov rdi,[rdx]",
        "mov rsi,[rdx+8]",
        "mov rcx,[rdx+24]",
        "mov rdx,[rdx+16]",
        "call rax",
        "mov rsp,rbp",
        "pop rbp",
        "ret"
    );
}
