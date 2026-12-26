PHDRS {
    code PT_LOAD FLAGS(5);
    data_ro PT_LOAD FLAGS(4);
    note PT_NOTE FLAGS(4);
    data_rw PT_LOAD FLAGS(6);
}
SECTIONS {
    . = 0;
    .text : { *(.text .text.*) } :code
    . = ALIGN(16384);
    .rodata : { *(.rodata .rodata.*) } :data_ro
    .note.glenda : ALIGN(8) { *(.note.glenda) } :data_ro :note
    . = ALIGN(16384);
    .data : { BYTE(0); *(.data .data.* .sdata .sdata.*) } :data_rw
    .bss (NOLOAD) : { *(.bss .bss.* .sbss .sbss.*) } :data_rw
    /DISCARD/ : { *(.dynamic .dynsym .dynstr .gnu.hash .hash .eh_frame* .comment .riscv.attributes) }
}
