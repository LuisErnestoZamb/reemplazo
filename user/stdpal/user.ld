/* Fixed ET_EXEC for the kernel's user-ELF loader.
 *
 * The large-code-model input section prefixes are explicit. Uninitialized data
 * is folded into the one .data output section: there is no .bss output section
 * and no second writable PT_LOAD. Every load starts on a fresh 4 KiB page so
 * read-only and writable mappings cannot overlap.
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
