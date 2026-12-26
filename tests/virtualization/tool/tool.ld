ENTRY(_start)
PHDRS { image PT_LOAD FLAGS(5); }
SECTIONS {
  . = 0x20000000;
  .text : { KEEP(*(.text.entry)) *(.text .text.*) } :image
  .rodata : { *(.rodata .rodata.* .srodata .srodata.*) *(.got .got.*) }
  .data : { *(.data* .bss* .sdata* .sbss*) }
  ASSERT(SIZEOF(.data) == 0, "Unexpected writable data")
  ASSERT(. <= 0x20010000, "Application overlaps RX")
  /DISCARD/ : { *(.eh_frame* .comment) }
}
