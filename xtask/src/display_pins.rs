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
            body.contains(
                "if addr < mmio || access_end > end || access_end > IDENTITY_MAP_LIMIT {"
            ),
            "the production path must bound the 4-byte access against the BAR0 window AND the 4 GiB identity map"
        );
        assert!(
            body.contains("return None;"),
            "an out-of-window register must return None, never a wrapped address"
        );

        let guard = index_of(
            body,
            "if addr < mmio || access_end > end || access_end > IDENTITY_MAP_LIMIT {",
            "mmio_read32",
        );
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
            "crate::display::modeset_to_boot_framebuffer(scan, &boot)",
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

    /// The panel's own size is tried before the boot tag's (2026-12-23: the
    /// 1024x768 tag left part of the 1280x800 panel unscanned), only when the
    /// firmware's live pipe proves it and video memory covers it, and the
    /// kernel then rebinds its framebuffer to what is scanned out.
    #[test]
    fn the_native_panel_mode_is_tried_first_and_rebinds_the_framebuffer() {
        let source = code(DISPLAY);
        let native = block_after(&source, "fn native_panel_mode(", "display.rs");
        assert!(native.contains("(hdisplay, vdisplay) != (PANEL_WIDTH, PANEL_HEIGHT)"));

        let modeset = block_after(&source, "pub fn modeset_to_boot_framebuffer(", "display.rs");
        assert!(modeset.contains("[native, Some(mode)]"));
        assert!(modeset.contains("&& gtt_backs(loc, info, plane_base, bytes)"));
        assert!(modeset.contains("!info.overlaps_boot_memory(fb.base, end)"));
        assert!(modeset.contains("ModeSetResult::RestoreFailed(_) => return None"));

        let main_rs = code("kernel/src/main.rs");
        let modeset = index_of(
            &main_rs,
            "crate::display::modeset_to_boot_framebuffer(scan, &boot)",
            "main.rs: the modeset call",
        );
        let rebind = index_of(
            &main_rs,
            "fb::init(&boot, &scanned_out);",
            "main.rs: rebind",
        );
        assert!(modeset < rebind);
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

    /// The identity-map bound (cross-review finding 2 on the modeset slice):
    /// the caller proves only `base < 4 GiB`, but entry.S identity-maps just
    /// the first 4 GiB — a base near the top of the 32-bit range leaves
    /// `base + reg + 4` unmapped. The shipped guards must therefore bound
    /// EVERY access's end (`base + reg + 4`) against `IDENTITY_MAP_LIMIT` —
    /// in the probe's read helper, the modeset adapter's window check, and
    /// the adapter's validated construction — and the modeset must build the
    /// adapter only through that constructor (a bare struct literal bypasses
    /// the construction-time window bound).
    #[test]
    fn the_mmio_bounds_every_access_end_against_the_identity_map() {
        let source = code(DISPLAY);

        assert!(
            source.contains("const IDENTITY_MAP_LIMIT: u64 = 1u64 << 32;"),
            "the identity-map limit must be a named constant (entry.S maps only the first 4 GiB)"
        );

        let read32 = block_after(&source, "unsafe fn mmio_read32(", "display.rs");
        assert!(
            read32.contains("access_end > IDENTITY_MAP_LIMIT"),
            "the probe's read helper must refuse accesses crossing the identity-map limit"
        );

        let constructor = block_after(
            &source,
            "fn new(base: u64) -> Option<Self> {",
            "display.rs: Bar0Mmio::new",
        );
        assert!(
            constructor.contains("window_end > IDENTITY_MAP_LIMIT"),
            "the adapter must refuse a BAR whose full 1 MiB window crosses the identity-map limit at construction"
        );
        assert!(
            constructor.contains("base == 0"),
            "the constructor must keep refusing a zero base"
        );

        let window_fn = block_after(
            &source,
            "fn window(&self, reg: u32) -> Option<u64> {",
            "display.rs: Bar0Mmio::window",
        );
        assert!(
            window_fn.contains("access_end > IDENTITY_MAP_LIMIT"),
            "every modeset access must be bounded against the identity-map limit, not just the BAR0 window"
        );

        let modeset = block_after(&source, "pub fn modeset_to_boot_framebuffer(", "display.rs");
        assert!(
            modeset.contains("Bar0Mmio::new(mmio)"),
            "the modeset must build the adapter through the validated constructor"
        );
        assert!(
            !modeset.contains("Bar0Mmio { base:"),
            "a bare struct literal bypasses the construction-time window bound"
        );

        let adapter = block_after(&source, "impl Mmio for Bar0Mmio {", "display.rs");
        let window = index_of(adapter, "self.window(reg)", "Bar0Mmio: the window check");
        let read = index_of(adapter, "read_volatile", "Bar0Mmio: the volatile read");
        let write = index_of(adapter, "write_volatile", "Bar0Mmio: the volatile write");
        assert!(
            window < read && window < write,
            "the window check must precede BOTH volatile dereferences in the adapter"
        );
    }

    /// The bound's edge semantics, mirrored as executable arithmetic: the
    /// kernel is never host-tested (D-11), so the host proves the SHAPE of
    /// the guards the source pins above require — an access may END exactly
    /// at the 4 GiB identity-map limit; anything crossing it is refused. Keep
    /// in sync with `mmio_read32` / `Bar0Mmio::new` / `Bar0Mmio::window` (the
    /// source pins fail when a guard's shape changes).
    #[test]
    fn the_identity_map_bound_allows_an_access_ending_exactly_at_the_limit() {
        const LIMIT: u64 = 1u64 << 32;
        const BAR0_SIZE: u64 = 0x10_0000;

        // Access shape (window()/mmio_read32): refuse when
        // `access_end > LIMIT` — so ending exactly at the limit is valid.
        let access_allowed = |access_end: u64| access_end <= LIMIT;
        assert!(
            access_allowed(LIMIT),
            "the last dword ending exactly at the 4 GiB limit is valid"
        );
        assert!(
            !access_allowed(LIMIT + 4),
            "the first dword crossing the 4 GiB limit is refused"
        );

        // Construction shape (Bar0Mmio::new): refuse when
        // `window_end > LIMIT` — a window ending exactly at the limit is the
        // last valid BAR placement.
        let construct =
            |base: u64| base != 0 && base.checked_add(BAR0_SIZE).is_some_and(|end| end <= LIMIT);
        assert!(
            construct(LIMIT - BAR0_SIZE),
            "a BAR whose window ends exactly at the 4 GiB limit is valid"
        );
        assert!(
            !construct(LIMIT - BAR0_SIZE + 4),
            "a BAR whose window crosses the 4 GiB limit is refused"
        );
        assert!(!construct(0), "a zero base is not a real BAR");
    }

    /// A refused MMIO write must surface as `MmioError::WriteRefused`, never
    /// be silently dropped (a dropped write can read back as
    /// stale-but-plausible state and fake a success): the adapter's write
    /// direction carries the crate's fallible signature, refuses with the
    /// error BEFORE any dereference, and returns `Ok(())` only after the
    /// volatile write completes.
    #[test]
    fn the_adapter_propagates_refused_writes_instead_of_dropping_them() {
        let source = code(DISPLAY);
        let adapter = block_after(&source, "impl Mmio for Bar0Mmio {", "display.rs");

        assert!(
            adapter
                .contains("fn write32(&mut self, reg: u32, value: u32) -> Result<(), MmioError> {"),
            "the adapter must implement the crate's fallible write signature"
        );
        let write32 = block_after(
            &source,
            "fn write32(&mut self, reg: u32, value: u32) -> Result<(), MmioError> {",
            "display.rs: Bar0Mmio::write32",
        );
        let refusal = index_of(
            write32,
            "Err(MmioError::WriteRefused { reg })",
            "Bar0Mmio::write32: the refusal",
        );
        let write = index_of(
            write32,
            "write_volatile",
            "Bar0Mmio::write32: the volatile write",
        );
        let ok = index_of(
            write32,
            "Ok(())",
            "Bar0Mmio::write32: the ok after the write",
        );
        assert!(
            refusal < write,
            "the refusal must return BEFORE the volatile write, not after it"
        );
        assert!(
            write < ok,
            "Ok(()) is returned only after the volatile write completes"
        );
    }

    /// Every `ModeSetResult` variant gets its own honest report line — the
    /// old blanket "rolled back" catch-all lied twice: `RestoreFailed` means
    /// the rollback explicitly failed (never describable as completed), and
    /// `ValidationRefused` means nothing was written and nothing needed
    /// rolling back. The match must stay exhaustive (no catch-all arm), so a
    /// future variant cannot inherit the wrong message.
    #[test]
    fn the_modeset_reports_each_result_variant_honestly() {
        let source = code(DISPLAY);
        let report = block_after(
            &source,
            "fn report_modeset(",
            "display.rs: the modeset result report",
        );

        assert!(
            !report.contains("other =>"),
            "no catch-all arm: every ModeSetResult variant must name its own honest message"
        );
        for variant in [
            "ModeSetResult::Success(",
            "ModeSetResult::ValidationRefused",
            "ModeSetResult::DpllWrite",
            "ModeSetResult::LvdsWrite",
            "ModeSetResult::PipeTimingWrite",
            "ModeSetResult::DpllReadbackMismatch(report)",
            "ModeSetResult::PipeReadbackMismatch(report)",
            "ModeSetResult::PlaneReadbackMismatch(report)",
            "ModeSetResult::RegReadbackMismatch(report)",
            "ModeSetResult::WriteRefused { reg }",
            "ModeSetResult::RestoreFailed(",
            "ModeSetResult::Timeout",
        ] {
            assert!(report.contains(variant), "the report must match {variant}");
        }

        // The emitted strings are literals (blanked by the projection), so
        // the wording is pinned on the raw text.
        let raw_source = raw(DISPLAY);
        assert!(
            raw_source
                .contains("ROLLBACK FAILED ({:?}) — display state NOT restored to firmware values"),
            "a failed rollback must be reported loudly, never as a completed one"
        );
        assert!(
            raw_source.contains("no value written; display state rolled back to firmware values"),
            "a refused write must be reported as refused, with the rolled-back state named"
        );
        assert!(
            raw_source.contains(
                "read back different from the written value (expected={:#010x} actual={:#010x}) — display state rolled back to firmware values"
            ),
            "a readback mismatch must name the register, the expected AND actual values, and the rolled-back state"
        );
        for headline in [
            "DPLL readback mismatch (reg={:#07x} expected={:#010x} actual={:#010x})",
            "PIPEBCONF readback mismatch (reg={:#07x} expected={:#010x} actual={:#010x})",
            "plane readback mismatch (reg={:#07x} expected={:#010x} actual={:#010x})",
        ] {
            assert!(
                raw_source.contains(headline),
                "the dedicated readback variants must keep their honest headline with values: {headline}"
            );
        }
        assert!(
            raw_source.contains("no register written, firmware display state untouched"),
            "a validation refusal touched nothing — it must not claim a rollback happened"
        );
        assert!(
            !raw_source.contains("{:?} — display state rolled back to firmware values"),
            "the old blanket catch-all message (any variant 'rolled back') must never return"
        );
    }

    /// The modeset's readback-mismatch report prints the FULL divergence
    /// set the crate collected before rolling back (the 2026-12-18 MacBook
    /// FATAL stopped at the table's first entry, FP0_B, and the other
    /// sixteen registers were never evaluated) plus the PLL-group
    /// immediate readbacks that separate "write ignored/clamped at write
    /// time" (`match=false`) from "changed later" (`match=true`) in one
    /// hardware log — and every readback-mismatch arm goes through it.
    #[test]
    fn the_modeset_reports_every_divergence_and_the_pll_immediate_readbacks() {
        let source = code(DISPLAY);
        let reporter = block_after(&source, "fn report_readback_divergences(", "display.rs");

        // The full set: one line per divergence, in table order — never
        // just the first.
        assert!(
            reporter.contains("for divergence in report.iter() {"),
            "the report must walk EVERY divergence the crate collected, not stop at the first"
        );
        // The PLL-group immediate readbacks: written vs read-back plus the
        // match flag, for every recorded entry.
        assert!(
            reporter.contains("for immediate in report.pll_immediate.iter().flatten() {"),
            "the report must print every PLL-group immediate readback"
        );

        // The value formats are emitted strings (blanked by the
        // projection), so they are pinned on the raw text.
        let raw_source = raw(DISPLAY);
        for needle in [
            "expected={:#010x} actual={:#010x}",
            "written={:#010x} read={:#010x} match=",
        ] {
            assert!(
                raw_source.contains(needle),
                "the divergence report must print {needle}"
            );
        }

        // All four readback-mismatch arms report through the helper, so no
        // variant can drop the divergence set or the immediates.
        let modeset = block_after(
            &source,
            "fn report_modeset(",
            "display.rs: the modeset result report",
        );
        for arm in [
            "ModeSetResult::DpllReadbackMismatch(report) =>",
            "ModeSetResult::PipeReadbackMismatch(report) =>",
            "ModeSetResult::PlaneReadbackMismatch(report) =>",
            "ModeSetResult::RegReadbackMismatch(report) =>",
        ] {
            assert!(modeset.contains(arm), "the report must match {arm}");
        }
        assert_eq!(
            modeset
                .matches("report_readback_divergences(report);")
                .count(),
            4,
            "every readback-mismatch arm must report the full divergence set"
        );
    }

    /// The gma950 git dependency is pinned to the unlock+quiesce rev — the
    /// FULL 8fa5fd9 hash (a90b9c4 plus the backlight; 10cafa0 before it builds on the quiesce 3a2c695, the
    /// divergence-report fb0dd45 and the quiescence-contract 00f558e:
    /// `modeset_transactional` QUIESCES the firmware-owned scanout —
    /// plane off → flush → bounded vblank wait → pipe off → bounded
    /// PIPEDSL settle → DPLL VCO off, each with a bounded readback
    /// acknowledgment — before the first PLL/modeset write, because the
    /// 2026-12-19 hardware run proved an enabled pipe ignores every
    /// FP/DPLL/timing write on 945 silicon; 10cafa0 then REMOVES the
    /// quiesce's LVDS port-off step — the 2026-12-20 deploy proved its
    /// enable-bit ack never lands with the pipe off, and upstream v2.6.39
    /// never clears LVDS_PORT_EN during a modeset — and UNLOCKS the
    /// mode-set register group with PP_CONTROL's 0xabcd key before every
    /// write, upstream's intel_lvds_prepare, restoring the exact
    /// original value last on every rollback; a90b9c4 then bypasses the pipe
    /// palette and owns the panel fitter), never the port-off
    /// 3a2c695 pin, the pre-quiesce fb0dd45/6757869 pins and never the
    /// value-blind 00f558e pin.
    #[test]
    fn the_gma950_dependency_is_pinned_to_the_palette_bypass_rev() {
        let manifest = raw("kernel/Cargo.toml");
        assert!(
            manifest.contains("rev = \"8fa5fd9d24efd6202fb84f29a5764a725cd03920\""),
            "gma950 must be pinned to the full 8fa5fd9 hash — backlight, palette bypass and panel fitter on top of the unlock+quiesce"
        );
        assert!(
            !manifest.contains("rev = \"10cafa07dec789450d482ef3d9111ee5b8b22b4d\""),
            "the 10cafa0 pin must not come back — it shows dark greys as blue and green on the real panel"
        );
        assert!(
            !manifest.contains("rev = \"3a2c69505d6fa4900079b99753daebde2cf5fc4f\""),
            "the port-off quiesce pin must not come back — its LVDS enable-bit ack never lands with the pipe off (hw-v5)"
        );
        assert!(
            !manifest.contains("rev = \"fb0dd45cf36822be0522430e8520abe0cc3e0cdf\""),
            "the pre-quiesce fb0dd45 pin must not come back — an enabled pipe ignores the PLL writes"
        );
        assert!(
            !manifest.contains("6757869e4460735a357e29157e483a5a5531ea0d"),
            "the pre-quiescence 6757869 pin must not come back"
        );
        assert!(
            !manifest.contains("rev = \"00f558e6ea6030b3ec1ccd5d106491413231cb32\""),
            "the value-blind 00f558e pin must not come back — the readback report needs fb0dd45"
        );
    }

    /// The two REQUIRED quiescence waits (gma950 00f558e) exist on
    /// `Bar0Mmio`, poll the real status registers ONLY through the bounded
    /// adapter path (no raw volatile derefs inside the waits), carry
    /// upstream's 50 ms / 100 ms bounds as documented poll caps, and fail
    /// closed: every refusal/exhaustion path returns `Err(QuiesceTimeout)`
    /// naming its stage — `Ok` only behind the real hardware condition.
    #[test]
    fn the_quiescence_waits_poll_the_bounded_path_and_fail_closed() {
        let source = code(DISPLAY);
        let adapter = block_after(&source, "impl Mmio for Bar0Mmio {", "display.rs");

        for signature in [
            "fn wait_vblank(&mut self) -> Result<(), QuiesceTimeout> {",
            "fn wait_pipe_off(&mut self) -> Result<(), QuiesceTimeout> {",
        ] {
            assert!(
                adapter.contains(signature),
                "Bar0Mmio must implement the crate's REQUIRED quiescence method: {signature}"
            );
        }

        let vblank = block_after(
            &source,
            "fn wait_vblank(&mut self) -> Result<(), QuiesceTimeout> {",
            "display.rs: Bar0Mmio::wait_vblank",
        );
        let pipe_off = block_after(
            &source,
            "fn wait_pipe_off(&mut self) -> Result<(), QuiesceTimeout> {",
            "display.rs: Bar0Mmio::wait_pipe_off",
        );

        // Both waits poll the real status registers through the bounded
        // helpers and never dereference MMIO themselves.
        for (body, name) in [(&vblank, "wait_vblank"), (&pipe_off, "wait_pipe_off")] {
            assert!(
                body.contains("self.read32(") && body.contains("self.window("),
                "{name} must poll through the bounded adapter path (window/read32), not raw derefs"
            );
            assert!(
                !body.contains("read_volatile") && !body.contains("write_volatile"),
                "{name} must not dereference MMIO outside the bounded path"
            );
        }

        // Each wait owns ITS OWN bounded delay, and the delay must be the
        // one its predicate can honestly afford: the vblank wait's event
        // latch tolerates the possibly-zero wait_ms(1) tick, but the
        // pipe-off settle loop compares STATE (round-3 HIGH: two samples
        // one possibly-zero tick apart can land in the same scanline), so
        // it must call the dedicated minimum-guaranteeing helper and never
        // the shared inter_poll_delay.
        assert!(
            vblank.contains("Self::inter_poll_delay()"),
            "wait_vblank must own a bounded inter-poll delay (the crate exposes no sleep)"
        );
        assert!(
            pipe_off.contains("Self::pipe_off_settle_delay()"),
            "wait_pipe_off must settle on the dedicated minimum-guaranteeing delay, not a bare wait_ms(1) tick"
        );
        assert!(
            !pipe_off.contains("Self::inter_poll_delay()"),
            "wait_pipe_off must never settle on inter_poll_delay: wait_ms(1) quantizes to (0, 10] ms, so two samples can land in the same still-scanning scanline"
        );
        let settle_delay = block_after(
            &source,
            "fn pipe_off_settle_delay() {",
            "display.rs: Bar0Mmio::pipe_off_settle_delay",
        );
        assert!(
            settle_delay.contains("crate::power::wait_ms(11);"),
            "the settle delay must be wait_ms(11) — the first wait_ms argument that guarantees a full 10 ms PIT interval (now_ms advances in +10 ms tick steps, so wait_ms(1) and wait_ms(2) both quantize to (0, 10] ms)"
        );
        assert!(
            !settle_delay.contains("wait_ms(1)") && !settle_delay.contains("wait_ms(2)"),
            "the settle delay must not regress to a single-tick wait_ms(1)/wait_ms(2): neither has a nonzero guaranteed minimum on this clock"
        );

        // vblank: the sticky W1C clear (read value OR the vblank bit, the
        // upstream idiom) comes BEFORE the poll, the only Ok sits behind the
        // real status predicate, and the timeout names its stage.
        assert!(
            vblank.contains("self.write32(")
                && vblank.contains("PIPEBSTAT_VBLANK_INTERRUPT_STATUS"),
            "wait_vblank must clear the sticky status with the upstream write-1-to-clear idiom before polling"
        );
        let clear = index_of(
            vblank,
            "self.write32(",
            "wait_vblank: the sticky-status clear",
        );
        let pending = index_of(
            vblank,
            "pipebstat_vblank_pending(",
            "wait_vblank: the real status predicate",
        );
        assert!(
            clear < pending,
            "wait_vblank must clear the sticky bit BEFORE polling for a fresh vblank"
        );
        let ok = index_of(vblank, "return Ok(())", "wait_vblank: the success return");
        assert!(
            pending < ok,
            "wait_vblank may return Ok only after the real vblank-status predicate fires"
        );
        assert!(
            vblank.contains("QuiesceStage::Vblank"),
            "wait_vblank must name its stage on the timeout paths"
        );

        // pipe-off: PIPEDSL settle — two samples one SETTLE DELAY apart
        // reading the same line — and its own stage on the timeout paths.
        assert!(
            pipe_off.contains("pipedsl_line(") && pipe_off.contains("REG_PIPEBDSL"),
            "wait_pipe_off must poll the PIPEDSL scanline through the crate's decoder"
        );
        let settle = index_of(pipe_off, "line == last", "wait_pipe_off: the settle test");
        let ok = index_of(
            pipe_off,
            "return Ok(())",
            "wait_pipe_off: the success return",
        );
        assert!(
            settle < ok,
            "wait_pipe_off may return Ok only when the scanline settled"
        );
        assert!(
            pipe_off.contains("QuiesceStage::PipeOff"),
            "wait_pipe_off must name its stage on the timeout paths"
        );

        // The caps are the documented conversion of upstream's 50 ms / 100 ms
        // bounds into poll counts (a vblank poll costs one wait_ms(1) tick,
        // a pipe-off poll one wait_ms(11) settle delay), and each wait's
        // loop actually runs its own cap.
        assert!(
            source.contains("const VBLANK_POLL_CAP: u32 = 50;")
                && source.contains("const PIPE_OFF_POLL_CAP: u32 = 100;"),
            "the poll caps must pin upstream's 50 ms / 100 ms quiescence bounds as documented iteration caps"
        );
        assert!(
            vblank.contains("for _ in 0..VBLANK_POLL_CAP {")
                && pipe_off.contains("for _ in 0..PIPE_OFF_POLL_CAP {"),
            "each wait's bounded loop must run its own documented cap"
        );
    }

    /// The settle floor, mirrored as executable arithmetic (the kernel is
    /// never host-tested, D-11): the pipe-off delay must be a `wait_ms`
    /// argument whose PIT-quantized delay has a nonzero guaranteed minimum,
    /// and that minimum must exceed one scanline of the documented DMT
    /// 1024x768@60 mode — 1344 pixels per line at a 65_000 kHz dot clock,
    /// i.e. 1344/65_000_000 s ≈ 20.68 µs per line (the superseded comment's
    /// ~92 µs claim was wrong by ~4.5×).
    #[test]
    fn the_pipe_off_settle_floor_exceeds_one_scanline() {
        // `clock::now_ms` = pit::ticks() * 1000 / HZ (HZ = 100): it advances
        // exactly +10 ms per IRQ0, so wait_ms(n) returns at the first tick
        // boundary at or past now_ms() + n — ceil(n/10) tick periods, with
        // infimum 10 * (ceil(n/10) - 1) ms.
        let ticks = |ms: u64| ms.div_ceil(10);
        let floor_ms = |ms: u64| 10 * (ticks(ms) - 1);
        assert_eq!(
            (ticks(1), floor_ms(1)),
            (1, 0),
            "wait_ms(1) can exit at the very next tick: infimum 0 ms"
        );
        assert_eq!(
            (ticks(2), floor_ms(2)),
            (1, 0),
            "wait_ms(2) quantizes like wait_ms(1) on this +10 ms-step clock — it is not a fix"
        );
        assert_eq!(
            (ticks(11), floor_ms(11)),
            (2, 10),
            "wait_ms(11) needs two tick boundaries out: guaranteed minimum > one full 10 ms interval"
        );

        // One scanline of the documented mode, and the floor in lines.
        let line_us = 1344.0 / 65_000.0 * 1000.0;
        assert!(
            (20.0..21.0).contains(&line_us),
            "DMT 1024x768@60 scans one line in {line_us:.2} µs (1344 px @ 65 MHz) — the old ~92 µs claim was wrong"
        );
        let lines_in_floor = 10_000.0 / line_us;
        assert!(
            lines_in_floor > 100.0,
            "the 10 ms settle floor spans ~{lines_in_floor:.0} scanlines — two samples that far apart cannot land in the same still-scanning line"
        );
    }
}
