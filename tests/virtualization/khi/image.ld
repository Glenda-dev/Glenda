SECTIONS
{
  . = image_base;
  __khi_image = .;
  .text : { KEEP(*(.text.start)) *(.text .text.*) }
  . = ALIGN(4096);
  ASSERT(shared_rx == 0 || . - image_base <= shared_rx, "KHI common RX exceeded")
  . = MAX(., image_base + shared_rx);
  __rx_end = .;
  .rodata : { *(.rodata .rodata.*) }
  . = ALIGN(4096);
  __bind = .;
  . += 4096;
  __rw = .;
  .data : { BYTE(0); *(.data .data.*) }
  .bss (NOLOAD) : { *(.bss .bss.* COMMON) }
  . = ALIGN(4096);
  __tls = .;
  . += 4096;
  . += 65536;
  __stack_top = .;
  /DISCARD/ : { *(.comment .note* .eh_frame*) }
}
