ENTRY(_start)

MEMORY {
    ROM (rx)  : ORIGIN = 0x00000000, LENGTH = 1024
    RAM (rwx) : ORIGIN = 0x00000000, LENGTH = 240
}

SECTIONS {
    .text 0x00000000 : {
        KEEP(*(.text.start))
        *(.text*)
        *(.rodata*)
    } > ROM

    /DISCARD/ : {
        *(.comment)
        *(.note*)
        *(.eh_frame*)
        *(.riscv.attributes)
    }
}
