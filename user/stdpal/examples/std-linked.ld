/* Overlay for the opt-in std-linked example. The package's default user.ld
 * still supplies the fixed-address section layout and its no_std ENTRY(_start).
 * This later ENTRY command roots the std example at its exported Rust `main`
 * without changing that default fixture or requiring a separate _start stub.
 */
ENTRY(main)
