ENTRY(_start)
PHDRS { image PT_LOAD FLAGS(5); }
SECTIONS {
  . = 0x10000;
  .text : { KEEP(*(.text.entry)) *(.text .text.*) } :image
  .rodata : { *(.rodata .rodata.* .srodata .srodata.*) *(.got .got.*) }
  .data : { *(.data* .bss* .sdata* .sbss*) }
  ASSERT(SIZEOF(.data) == 0, "Unexpected writable data")
  ASSERT(. <= 0x20000, "Application overlaps RX")
  .safepoint 0x1f000 : { KEEP(*(.safepoint)) } :image
  ASSERT(SIZEOF(.safepoint) <= 4096, "Oversized safepoint")
  /DISCARD/ : { *(.eh_frame* .comment) }
}
