//! The GMA950 probe's BAR0 bound (issue #30 item 3).
//!
//! The kernel is never host-tested (D-11) and QEMU has no GMA950, so
//! `display::probe_gma950` returns before the first register read in every
//! lane; the MacBook is the only place the reads execute. The round-3 review
//! found the register-offset addend unbounded: BAR0's *base* passed the 4 GiB
//! identity-map check, but `base + 0x71190` was not bounded against the BAR's
//! own 1 MiB window, and the only guard was a `debug_assert!` — which compiles
//! out of the release kernel, leaving the production path with no bound at
//! all.
//!
//! These pins guard the shipped source with `f15_pins`' comment- and
//! literal-aware projection (a comment can never satisfy a needle), so the
//! re-derived mutations fail here before any VM boots:
//!
//! - the tuple of volatile reads put back with no bound → the runtime-guard
//!   pins fail (and the `debug_assert!` negative control fails if the assert
//!   is restored);
//! - the `Option` return narrowed back to `u32` (a wrapping read) → the
//!   signature pin fails;
//! - the refusal arm dropped from the caller (so a bad BAR still reads) →
//!   the caller pin fails.
//!
//! The runtime proof is the operator's MacBook re-boot; the host can only pin
//! the wiring that makes the refusal possible.

#[cfg(test)]
pub(crate) mod tests {
    use crate::f15_pins::tests::{block_after, code, index_of};
    use crate::repo_root;

    const DISPLAY: &str = "kernel/src/display.rs";

    /// The unsanitized text — needed only for the two emitted strings
    /// (`GMA_PROBE_OK` and the refusal line), which `code()` blanks on purpose.
    /// Both are quoted here so a doc-comment mention cannot satisfy the pin.
    fn raw(relative: &str) -> String {
        std::fs::read_to_string(repo_root().join(relative))
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"))
    }

    /// The bound must be a runtime `if` that returns `None` **before** any
    /// dereference, and the helper's type must make the refusal unignorable.
    #[test]
    fn the_gma_probe_refuses_a_register_outside_the_bar0_window() {
        let source = code(DISPLAY);
        let body = block_after(&source, "unsafe fn mmio_read32(", "display.rs");

        assert!(
            source.contains("unsafe fn mmio_read32(mmio: u64, reg: u32) -> Option<u32>"),
            "mmio_read32 must return Option<u32> so a refused read is unignorable (a bare u32 is a wrapping read)"
        );
        assert!(
            !body.contains("debug_assert!"),
            "the BAR0 bound must not be a debug_assert!: it compiles out of the release kernel"
        );
        assert!(
            body.contains("mmio.checked_add(u64::from(reg))?"),
            "the offset add must be overflow-checked, not a bare `mmio + reg`"
        );
        assert!(
            body.contains("if addr < mmio || access_end > end {"),
            "the production path must bound the 4-byte access against the BAR0 window"
        );
        assert!(
            body.contains("return None;"),
            "an out-of-window register must return None, never a wrapped address"
        );

        let guard = index_of(body, "if addr < mmio || access_end > end {", "mmio_read32");
        let fence = index_of(body, "return None;", "mmio_read32: the guard's return");
        let volatile = index_of(body, "read_volatile(addr as *const u32)", "mmio_read32");
        assert!(
            guard < fence && fence < volatile,
            "the guard must return before the volatile read, not after it"
        );
    }

    /// Every probe register goes through the bounded read, and the caller
    /// reports a refusal and returns **without** `GMA_PROBE_OK`.
    #[test]
    fn the_probe_reports_a_refused_read_instead_of_hanging_or_marking_ok() {
        let source = code(DISPLAY);
        assert!(
            source.contains("const PROBE_REGISTERS: [u32; 12] = ["),
            "the twelve probe registers must stay enumerated for the bounded read loop"
        );

        let reads = block_after(&source, "unsafe fn read_probe_registers(", "display.rs");
        assert!(
            reads.contains("mmio_read32(mmio, reg)"),
            "read_probe_registers must read through the bounded mmio_read32"
        );
        assert!(
            reads.contains("return None;"),
            "read_probe_registers must propagate the refusal"
        );
        assert!(
            !reads.contains("read_volatile"),
            "read_probe_registers must not dereference MMIO itself"
        );

        let probe = block_after(&source, "pub fn probe_gma950(", "display.rs");
        assert!(
            probe.contains("read_probe_registers(mmio)"),
            "probe_gma950 must read through the bounded helper"
        );
        assert!(
            !probe.contains("read_volatile"),
            "probe_gma950 must not bypass the helper with a direct volatile read"
        );

        // The caller must return on a refusal before the OK marker is minted.
        // The two needles are emitted strings, so they are checked on the raw
        // text (the projection blanks literal bodies); quoting `GMA_PROBE_OK`
        // keeps the doc-comment mentions out of the match.
        let raw_source = raw(DISPLAY);
        let refusal = index_of(
            &raw_source,
            "FATAL: gma: BAR0 read refused",
            "display.rs: the refusal line",
        );
        let marker = index_of(&raw_source, "\"GMA_PROBE_OK\"", "display.rs: the OK marker");
        assert!(
            refusal < marker,
            "the refusal must return before GMA_PROBE_OK, so a bad BAR can never mint the marker"
        );
    }
}
