ENTRY(_start)
PHDRS { app PT_LOAD FILEHDR PHDRS FLAGS(5); }
SECTIONS {
 . = 0x410000 + SIZEOF_HEADERS;
 .text : { *(.text*) *(.rodata*) } :app
 ASSERT(. <= 0x411000, "worker exceeds one code page")
 /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) }
}
