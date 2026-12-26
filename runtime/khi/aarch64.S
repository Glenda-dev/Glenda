.section .text.start,"ax"
.global _start
_start:
    adrp x9, __stack_top
    add x9, x9, :lo12:__stack_top
    mov sp, x9
    bl hardware_main
1:
    wfi
    b 1b

.text
.global khi_hvc
khi_hvc:
    hvc #0
    ret
