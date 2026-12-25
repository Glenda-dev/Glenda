// Boot CPU only. The first subject's entire return chain stays on its stack.
.text
.balign 4
.global glenda_native_enter
glenda_native_enter:
    sub sp, sp, #112
    .irp n,18,19,20,21,22,23,24,25,26,27,28,29,30
    str x\n, [sp, #8*(\n-18)]
    .endr
    mrs x9, tpidr_el0
    str x9, [sp, #104]
    adrp x9, glenda_native_saved_sp
    mov x10, sp
    str x10, [x9, :lo12:glenda_native_saved_sp]
    msr tpidr_el0, x1
    cbnz x3, glenda_native_resume
    mov sp, x0
    ldp x0, x1, [x2]
    ldp x2, x3, [x2, #16]
    .irp n,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    mov x\n, xzr
    .endr
    b glenda_native_start

.global glenda_native_start
glenda_native_start:
    mov x4, sp
    b glenda_native_body

.global glenda_native_leave
glenda_native_leave:
    adrp x9, glenda_native_saved_sp
    ldr x10, [x9, :lo12:glenda_native_saved_sp]
    str xzr, [x9, :lo12:glenda_native_saved_sp]
    mov sp, x10
    ldr x9, [sp, #104]
    msr tpidr_el0, x9
    .irp n,18,19,20,21,22,23,24,25,26,27,28,29,30
    ldr x\n, [sp, #8*(\n-18)]
    .endr
    add sp, sp, #112
    ret

.global glenda_native_pause
glenda_native_pause:
    sub sp, sp, #112
    .irp n,18,19,20,21,22,23,24,25,26,27,28,29,30
    str x\n, [sp, #8*(\n-18)]
    .endr
    mrs x9, tpidr_el0
    str x9, [sp, #104]
    mov x9, sp
    str x9, [x0]
    b glenda_native_leave

glenda_native_resume:
    mov sp, x3
    ldr x9, [sp, #104]
    msr tpidr_el0, x9
    .irp n,18,19,20,21,22,23,24,25,26,27,28,29,30
    ldr x\n, [sp, #8*(\n-18)]
    .endr
    add sp, sp, #112
    ret
