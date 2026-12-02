/* Build-only ring-3 entry. The kernel supplies the initial user stack. */
    .section .text.entry, "ax"
    .globl _start
    .type _start, @function
_start:
    cld
    andq $-16, %rsp
    call main

    /* main is divergent; retain a defensive fallback if that changes. */
    movl $1, %eax               /* SYS_EXIT = 1 */
    xorl %edi, %edi
    int $0x80
1:
    pause                       /* hlt is privileged in ring 3 */
    jmp 1b
    .size _start, .-_start

    .section .note.GNU-stack, "", @progbits
