//! Host-side source projections for the visual modernization, part 2 (packet
//! 52: the complete desktop, the pointer, the chrome, the real editor).
//!
//! Same discipline as `visual_pins`: the kernel is never host-tested (D-11),
//! so these tests inspect the shipped source through the comment/literal-aware
//! projection and pin **where** each increment's invariants are wired. The
//! runtime proof stays the QEMU lanes (`cargo xtask desktoptest` / `wmtest` /
//! `smoke`) and the operator's eyeball on the real MacBook2,1 panel.

#[cfg(test)]
mod pin_tests {
    use crate::f15_pins::tests::{block_after, code, index_of};

    /// Packet 52 B2 (increment I1): the desktop branch disables the console
    /// mirror **before** the ring-3 handoff and passes `mirror=false` to
    /// `boot_proof`, so at ring-3 entry `console_band_rows()` is `None`, the
    /// compositor owns the whole panel, and no mirrored console band repaints
    /// the top half over its frame ("media pantalla"). Every other boot that
    /// hands off to ring 3 keeps `true` — their scenes keep the band.
    #[test]
    fn the_desktop_boot_hands_the_whole_panel_to_the_compositor() {
        let main = code("kernel/src/main.rs");

        let desktop = block_after(&main, "if desktop {", "main.rs desktop branch");
        let disable = index_of(desktop, "fb::disable_mirror()", "desktop branch");
        let boot = index_of(
            desktop,
            "crate::userland::boot_proof(false)",
            "desktop branch",
        );
        assert!(
            disable < boot,
            "the mirror must be off before the ring-3 handoff"
        );
        assert_eq!(
            desktop.matches("crate::userland::boot_proof(").count(),
            1,
            "exactly one ring-3 handoff in the desktop branch"
        );

        let tabshell = block_after(&main, "if tabshell {", "main.rs tabshell branch");
        index_of(
            tabshell,
            "crate::userland::boot_proof(true)",
            "tabshell branch keeps the console band",
        );

        let load = code("kernel/src/userland/load.rs");
        let boot_body = block_after(&load, "fn boot_proof(mirror: bool)", "load.rs boot_proof");
        let gate = index_of(boot_body, "if mirror {", "load.rs boot_proof mirror gate");
        let enable = index_of(
            boot_body,
            "crate::fb::enable_mirror()",
            "load.rs boot_proof mirror enable",
        );
        assert!(
            gate < enable,
            "the mirror enable must sit inside the `if mirror` gate"
        );
        // M1 ordering: the mirror decision is the first thing the boot proof
        // does, before the no-module early return can skip it.
        let hello = index_of(boot_body, "module::hello_bytes()", "load.rs boot_proof");
        assert!(
            enable < hello,
            "the mirror gate precedes the no-module early return"
        );
    }

    /// Packet 52 B1 (the whole-panel split): with the mirror off, ring-3
    /// window placement must NOT be band-limited — `console_band_rows()` is
    /// `None` exactly when the mirror is off, and `client_frame_avoids_
    /// console_band` refuses `None` (its "unproven" arm), so the gate must
    /// short-circuit on the mirror state *before* consulting the band. The
    /// mirror-on path keeps both its band check and its unproven refusal.
    #[test]
    fn the_band_gate_allows_whole_panel_placement_when_the_mirror_is_off() {
        let window = code("kernel/src/userland/gfx_window.rs");
        let create = block_after(&window, "fn sys_create(", "gfx_window sys_create");
        let fits = index_of(create, "client_frame_fits(", "gfx_window sys_create");
        let mode = index_of(create, "crate::fb::mirroring()", "gfx_window band gate");
        let band = index_of(
            create,
            "client_frame_avoids_console_band(",
            "gfx_window band gate",
        );
        assert!(
            fits < mode && mode < band,
            "the whole-panel short-circuit must sit between the geometry fit and the band check"
        );
        // The refusal itself is untouched: an intersecting frame still fails
        // closed with its diagnostic and EINVAL. The diagnostic is a string
        // literal (blanked by the projection), so this needle reads the raw
        // source — and the projection guarantees it sits inside real code.
        let raw_window =
            std::fs::read_to_string(crate::repo_root().join("kernel/src/userland/gfx_window.rs"))
                .expect("kernel/src/userland/gfx_window.rs");
        assert!(raw_window.contains("window intersects the console band"));
    }
}
