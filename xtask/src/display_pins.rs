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

    /// The probe must read PIPESRC at the documented Gen3 offset `0x6101c`
    /// (i915_reg.h v2.6.39 `_PIPEBSRC`, the gma950 crate's `REG_PIPEBSRC`).
    /// The shipped probe read `0x7101C` — an undefined slot between
    /// `PIPEBCONF` (`0x71008`) and `PIPEBSTAT` (`0x71024`) that reads as zero
    /// on hardware and decoded to the bogus "plane 1x1" in the 2026-12-17
    /// MacBook FATAL; no modeset can make that read agree with the fb tag.
    #[test]
    fn the_probe_reads_pipesrc_at_the_documented_gen3_offset() {
        let source = code(DISPLAY);
        assert!(
            source.contains("const REG_PIPEBSRC: u32 = 0x6101C;"),
            "PIPESRC pipe B must sit at 0x6101C per i915_reg.h v2.6.39"
        );
        assert!(
            !source.contains("0x7101C"),
            "the undefined 0x7101C offset must never come back in display.rs code"
        );
    }

    /// The modeset must run BEFORE the probe in the boot flow: the probe's
    /// self-check compares live pipe/plane state against the Multiboot2 tag,
    /// so it must observe kernel-programmed state, not the previous OS's
    /// leftovers (the 2026-12-17 MacBook FATAL: firmware left 1280x800 pipe
    /// timing and plane base 0 against a 1024x768 fb tag).
    #[test]
    fn the_modeset_runs_before_the_probe_in_the_boot_flow() {
        let main_rs = code("kernel/src/main.rs");
        let modeset = index_of(
            &main_rs,
            "crate::display::modeset_to_boot_framebuffer(scan, &boot);",
            "main.rs: the modeset call",
        );
        let probe = index_of(
            &main_rs,
            "crate::display::probe_gma950(scan, &boot);",
            "main.rs: the probe call",
        );
        assert!(
            modeset < probe,
            "the modeset must run before the probe's self-check, so the check judges kernel-programmed state"
        );
    }

    /// The programmed mode is the documented VESA DMT 1024x768@60, the
    /// fb-tag-driven refusals stay fail-closed (unknown geometry, padded
    /// pitch, non-32bpp, out-of-window base), and the only modeset is the
    /// gma950 crate's transactional one (snapshot → write → readback →
    /// rollback) — not a second hand-rolled write sequence.
    #[test]
    fn the_modeset_targets_dmt_1024x768_through_the_transactional_crate_entry() {
        let source = code(DISPLAY);
        let modeset = block_after(&source, "pub fn modeset_to_boot_framebuffer(", "display.rs");

        assert!(
            modeset.contains("mode_for_framebuffer(fb.width, fb.height)"),
            "the mode must be derived from the boot tag's geometry"
        );
        assert!(
            modeset.contains("fb.pitch != fb.width * 4"),
            "a padded-pitch fb can never match the crate's mode-derived stride — refuse it"
        );
        assert!(
            modeset.contains("fb.bpp != 32"),
            "the crate only encodes 32bpp — refuse any other tag"
        );
        assert!(
            modeset.contains("fb.base.get() >= (1u64 << 32)"),
            "DSPBADDR is a 32-bit register — an out-of-window base must refuse"
        );
        assert!(
            modeset.contains("gma950::modeset_transactional("),
            "the only modeset is the crate's transactional entry point (rollback on readback mismatch)"
        );

        // The DMT timing values themselves (numeric literals survive the
        // projection): VESA DMT ID 0x10 — 65 MHz pixel clock, 1344x806
        // totals, -HSync -VSync.
        let mode = block_after(
            &source,
            "const MODE_1024X768_60: Mode = Mode {",
            "display.rs",
        );
        for (needle, what) in [
            ("hdisplay: 1024,", "h active"),
            ("hsync_start: 1048,", "h front porch 24"),
            ("hsync_end: 1184,", "h sync width 136"),
            ("htotal: 1344,", "h total"),
            ("vdisplay: 768,", "v active"),
            ("vsync_start: 771,", "v front porch 3"),
            ("vsync_end: 777,", "v sync width 6"),
            ("vtotal: 806,", "v total"),
            ("dot_khz: 65_000,", "DMT pixel clock"),
        ] {
            assert!(mode.contains(needle), "DMT 1024x768@60 pins the {what}");
        }
    }

    /// The modeset's write path carries the issue #30 bound too: `Bar0Mmio`
    /// checks every access against the BAR0 window before dereferencing, in
    /// both directions, through overflow-checked arithmetic — never a bare
    /// add.
    #[test]
    fn the_modeset_mmio_adapter_bounds_reads_and_writes() {
        let source = code(DISPLAY);
        let adapter = block_after(&source, "impl Mmio for Bar0Mmio {", "display.rs");

        let window = index_of(adapter, "self.window(reg)", "Bar0Mmio: the window check");
        let read = index_of(adapter, "read_volatile", "Bar0Mmio: the volatile read");
        assert!(
            window < read,
            "the window check must precede the volatile read in the adapter"
        );
        assert!(
            adapter.contains("write_volatile"),
            "the adapter implements the crate's write direction (the modeset path)"
        );
        assert!(
            adapter.contains("return 0;"),
            "a refused read returns a neutral value; the transactional readback then mismatches"
        );

        let window_fn = block_after(
            &source,
            "fn window(&self, reg: u32) -> Option<u64> {",
            "display.rs: Bar0Mmio::window",
        );
        assert!(
            window_fn.contains("checked_add"),
            "the window math must be overflow-checked, not a bare add"
        );
        assert!(
            window_fn.contains("return None;"),
            "an out-of-window access must refuse, never wrap"
        );
    }
}
