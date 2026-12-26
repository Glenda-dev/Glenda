ENTRY(efi_main)
SECTIONS {
    . = 0x1000;
    .text : ALIGN(4096) { KEEP(*(.text.efi_main)) *(.text .text.*) }
    .rodata : ALIGN(4096) { *(.rodata .rodata.* .srodata .srodata.*) }
    .data : ALIGN(4096) {
        *(.data .data.* .sdata .sdata.*) *(.got .got.*)
        *(.bss .bss.* .sbss .sbss.*)
    }
    .rela.dyn : ALIGN(4096) { *(.rela.dyn) }
    /DISCARD/ : { *(.eh_frame* .comment .debug_*) }
}
