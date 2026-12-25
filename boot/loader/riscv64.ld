/* GenFw places the first section after one aligned PE header page.
 * Preserve the ELF relative addresses and all base relocations. */
OUTPUT_ARCH(riscv)
ENTRY(efi_main)
SECTIONS
{
    . = 0x1000;
    .text : ALIGN(4096) {
        KEEP(*(.text.efi_main))
        *(.text .text.*)
        *(.rodata .rodata.* .srodata .srodata.*)
    }
    .data : ALIGN(4096) {
        *(.data .data.* .sdata .sdata.*)
        *(.got .got.*)
        *(.bss .bss.* .sbss .sbss.*)
    }
    /DISCARD/ : { *(.eh_frame* .comment .debug_*) }
}
