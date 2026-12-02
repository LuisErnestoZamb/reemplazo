/* ALLOC_P0 user ELF: fixed ET_EXEC, no separate .bss output section, no W|X.
 * Large-code-model section prefixes are explicit. Uninitialised data stays in
 * the existing RW PT_LOAD when present; no additional RW segment is invented.
 */
OUTPUT_FORMAT("elf64-x86-64")
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)

USER_BASE = 0x0000008000000000;

SECTIONS {
    . = USER_BASE + 0x1000;

    .text : ALIGN(4K) {
        KEEP(*(.text.entry))
        *(.text .text.* .ltext .ltext.*)
    }

    .rodata : ALIGN(4K) {
        *(.rodata .rodata.* .lrodata .lrodata.*)
    }

    . = ALIGN(4K);
    .data : {
        *(.got .got.*)
        *(.data.rel.ro .data.rel.ro.*)
        *(.data .data.* .ldata .ldata.*)
        *(COMMON)
        *(.bss .bss.* .lbss .lbss.*)
    }

    /DISCARD/ : {
        *(.eh_frame*)
        *(.comment)
        *(.note*)
    }
}
