ENTRY(_start)

PHDRS
{
    code PT_LOAD FLAGS(5);
    ro   PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
}

SECTIONS
{
    . = 0xffffffff80000000;
    .text : {
        KEEP(*(.text.boot))
        . = _start + 0x100;
        KEEP(*(.text.first))
        . = ALIGN(4096);
        KEEP(*(.text.secondary))
        . = ALIGN(4096);
        KEEP(*(.text.user_fixture))
        ASSERT(. <= glenda_user_fixture + 4096, "native fixture exceeds its isolated code page")
        . = ALIGN(4096);
        *(.text .text.*)
        . = ALIGN(4096);
    } :code

    .rodata : {
        *(.rodata .rodata.* .srodata .srodata.*)
        *(.data.rel.ro .data.rel.ro.*)
        . = ALIGN(4096);
    } :ro

    .data : {
        *(.data .data.* .sdata .sdata.*)
        *(.got .got.*)
    } :data
    .bss (NOLOAD) : {
        *(.sbss .sbss.* .bss .bss.*)
        *(COMMON)
        . = ALIGN(4096);
    } :data
    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .comment .note.*) }
}

ASSERT(_start == 0xffffffff80000000, "wrong kernel entry")
ASSERT(glenda_first == _start + 0x100, "wrong first subject entry")
