// QEMU starts with aligned SP. Enter the C setup function with ABI alignment.
.text
.globl fixture
fixture:
#if defined(__x86_64__)
    call setup
#elif defined(__aarch64__)
    bl setup
#elif defined(__riscv)
    call setup
#else
    bl setup
#endif
.globl enter
enter:
#if defined(__x86_64__)
    add $8, %rsp
    jmp _start
#elif defined(__aarch64__)
    b _start
#elif defined(__riscv)
    tail _start
#else
    b _start
#endif
