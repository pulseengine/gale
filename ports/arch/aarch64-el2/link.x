/* QEMU virt physical map as the monitor uses it (RAM starts at 0x4000_0000):
 *   0x4000_0000  left to QEMU (it places the device tree at the start of RAM)
 *   0x4020_0000  the monitor: code, data, stage-2 tables, stack      (2 MiB)
 *   0x4040_0000  tenant A's block                                    (2 MiB)
 *   0x4060_0000  tenant B's block                                    (2 MiB)
 * The tenant blocks are 2 MiB-aligned because stage-2 maps each as one level-2
 * block. Run with -m 128M or more. */
ENTRY(_start)

SECTIONS
{
    . = 0x40200000;
    .text : {
        KEEP(*(.text.boot))
        *(.text .text.*)
    }
    .rodata : ALIGN(8) { *(.rodata .rodata.*) }
    .data : ALIGN(8) { *(.data .data.*) }
    .bss (NOLOAD) : ALIGN(4096) {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(16);
        __bss_end = .;
    }
    .stack (NOLOAD) : ALIGN(4096) {
        . += 0x10000;
        __stack_top = .;
    }
    ASSERT(. <= 0x40400000, "the monitor overflows its 2 MiB")

    .tenant_a 0x40400000 : {
        __tenant_a_start = .;
        KEEP(*(.tenant_a))
    }
    ASSERT(. <= 0x40600000, "tenant A overflows its 2 MiB block")

    .tenant_b 0x40600000 : {
        __tenant_b_start = .;
        KEEP(*(.tenant_b))
    }
    ASSERT(. <= 0x40800000, "tenant B overflows its 2 MiB block")

    /DISCARD/ : { *(.comment) *(.note .note.*) *(.eh_frame*) }
}
