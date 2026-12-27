ENTRY(_start)
PHDRS { app PT_LOAD FILEHDR PHDRS FLAGS(5); }
SECTIONS {
 . = 0x410000 + SIZEOF_HEADERS;
 .text : { *(.text*) *(.rodata*) } :app
 ASSERT(. <= (DEFINED(LOCAL_PID1) ? 0x412000 : 0x411000), "worker exceeds code limit")
 /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) }
}
