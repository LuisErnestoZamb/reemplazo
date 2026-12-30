//! Host-side source projections for the visual modernization, part 1 (packet
//! 50: the font stack and the theme).
//!
//! The kernel is never host-tested (D-11), so — like `f15_pins` — these tests
//! inspect the shipped source through the comment/literal-aware projection and
//! pin **where** the AA title path, the theme re-exports and the compiled-in
//! font are wired. The runtime proof stays the QEMU lanes
//! (`cargo xtask wmtest` / `smoke`) and the operator's eyeball.
//!
//! The one test that executes real code executes the **shared crate**: the
//! title strings are rasterized on the host with the same `fontkit` the kernel
//! links, and the resulting ink is checked against the theme's geometry — so a
//! font, size or inset change that would cover a `wmtest` probe pixel fails
//! here, before any VM boots.

#[cfg(test)]
mod pin_tests {
    use crate::f15_pins::tests::{block_after, code, index_of};

    // Exact palette pins for visual probes
    const DESKTOP: u32 = 0x17_324A;
    const DESKTOP_RUN: u32 = 0x21_445F;
    const BORDER: u32 = 0x33_3333;
    const ACCENT: u32 = 0x22_66AA;
    const ACCENT_IDLE: u32 = 0x46_5565;
    const CHIP_ACTIVE: u32 = 0x22_66AA;
    const PANEL: u32 = 0x1E_1E1E;
    const PANEL_RAISED: u32 = 0x2A_2A2A;
    const TEXT: u32 = 0xF4_F7FA;
    const TEXT_MUTED: u32 = 0xA9_A9A9;
    const TERMINAL_TEXT: u32 = 0xB7_E3C0;
    const SURFACE_SUNKEN: u32 = 0x11_1111;
    const TAB_STRIP: u32 = 0x08_0808;
    const TAB_ACTIVE: u32 = 0x33_3333;
    const TAB_HOVER: u32 = 0x21_2121;
    const TAB_SEPARATOR: u32 = 0x4A_4A4A;
    const NOTE_BG: u32 = 0xE7_E2D5;
    const TEXT_INVERSE: u32 = 0x25_2A30;
    const CURSOR_FILL: u32 = 0xFF_FFFF;
    const CURSOR_OUTLINE: u32 = 0x00_0000;
    const FOCUS_RING: u32 = 0x5DA8FF;

    /// §2 increment 1: the kernel's **title** text draws through the scalable
    /// antialiased path, and only the title does.
    #[test]
    fn the_title_text_uses_the_scalable_antialiased_path() {
        let font = code("kernel/src/gfx/font.rs");
        assert!(
            font.contains("pub struct AaFont"),
            "the kernel needs the AA renderer in gfx/font.rs"
        );
        assert!(font.contains("fontkit::embedded_font()"));
        assert!(
            font.contains("blend_over("),
            "coverage must be blended source-over, not thresholded"
        );
        assert!(
            font.contains("take(MAX_TEXT_CHARS)"),
            "the AA path keeps the 128-codepoint bound"
        );

        let compositor = code("kernel/src/gfx/compositor.rs");
        let draw = block_after(&compositor, "fn draw_window(", "compositor.rs");
        assert!(
            draw.contains("self.title_font.as_mut()"),
            "the title bar must draw through the AA font"
        );
        assert_eq!(
            draw.matches("font.draw_text(").count(),
            1,
            "exactly one AA draw site: the title"
        );
        // The terminal and note clients keep the 8x8 bitmap path, whose exact
        // glyph pixels `wmtest::assert_terminal_text` reads; the third bitmap
        // draw is the title's own fail-soft arm.
        assert_eq!(
            draw.matches("BitmapFont::Builtin8x8.draw_text(").count(),
            3,
            "the two client draws and the title fallback stay on the bitmap path"
        );
        assert!(
            draw.contains("None => BitmapFont::Builtin8x8.draw_text("),
            "the AA title's fallback must be the bitmap font, not a hidden substitute"
        );
        // The one terminal is the compositor's; its window only names it.
        assert!(draw.contains("Client::Terminal => {"));
        assert!(draw.contains("self.terminal.lines.iter()"));
        // The AA draw must be the title's, not a client's.
        let title = index_of(draw, "self.title_font.as_mut()", "draw_window");
        let clients = index_of(draw, "let client = window.client_rect()", "draw_window");
        assert!(title < clients, "the title draws before the client area");
    }

    /// §3 neutrality: the PSF probe (the `WM_OK` readback) and the console band
    /// are untouched by the title switch.
    #[test]
    fn the_psf_probe_and_console_paths_are_untouched() {
        let compositor = code("kernel/src/gfx/compositor.rs");
        let render = block_after(&compositor, "pub fn render(", "compositor.rs");
        assert!(
            render.contains("psf_probe_font()"),
            "the WM_OK probe line must stay in render()"
        );
        assert!(render.contains("Scale::X2"));
        // The compositor's own hardcoded palette is gone: every role is the
        // theme's.
        for role in [
            "DESKTOP",
            "DESKTOP_RUN",
            "BORDER",
            "ACCENT",
            "ACCENT_IDLE",
            "TEXT",
            "SURFACE_SUNKEN",
            "TERMINAL_TEXT",
            "NOTE_BG",
            "TEXT_INVERSE",
            "CURSOR_FILL",
            "CURSOR_OUTLINE",
        ] {
            assert!(
                compositor.contains(&format!("mmpolicy::theme::{role}")),
                "the compositor must re-export theme::{role}, not a literal"
            );
        }
        for literal in [
            "const DESKTOP: Color = 0x",
            "const TITLE_ACTIVE: Color = 0x",
        ] {
            assert!(
                !compositor.contains(literal),
                "a hardcoded palette survived: {literal}"
            );
        }
    }

    /// §6.1: the font is compiled in — no disk, no network, no fetch. The boot
    /// smoke runs with no disk at all.
    #[test]
    fn the_font_is_compiled_in() {
        let lib = code("fontkit/src/lib.rs");
        // The path is a string literal, which the projection blanks by
        // design: read the raw source for the embedding itself.
        let raw = std::fs::read_to_string(crate::repo_root().join("fontkit/src/lib.rs"))
            .expect("fontkit/src/lib.rs");
        assert!(
            raw.contains("include_bytes!(\"../assets/DejaVuSans-latin1.ttf\")"),
            "the subset must be embedded, not read at runtime"
        );
        for forbidden in ["fs::read", "std::fs", "net::http", "TcpStream"] {
            assert!(
                !lib.contains(forbidden),
                "fontkit must not reach for {forbidden}"
            );
        }
        let manifest = std::fs::read_to_string(crate::repo_root().join("kernel/Cargo.toml"))
            .expect("kernel manifest");
        assert!(
            manifest.contains("fontkit = { path = \"../fontkit\" }"),
            "the kernel must depend on the workspace crate"
        );
        let workspace = std::fs::read_to_string(crate::repo_root().join("Cargo.toml"))
            .expect("workspace manifest");
        assert!(
            workspace.contains("\"fontkit\""),
            "fontkit must be a root-workspace member (packet 50 §2: beside mmpolicy)"
        );
        // The license travels with the bytes.
        let license = crate::repo_root().join("fontkit/assets/LICENSE-DejaVu.txt");
        assert!(license.is_file(), "the bundled font's license must ship");
    }

    /// §4 / D-57: the parser lands **with** its fuzz target.
    #[test]
    fn the_parser_lands_with_its_fuzz_target() {
        let path = crate::repo_root().join("fontkit/tests/fuzz_ttf.rs");
        let source = std::fs::read_to_string(&path).expect("fontkit fuzz target");
        assert!(
            source.contains("catch_unwind"),
            "a panic must be a test failure, not a crash"
        );
        assert!(
            source.contains("xorshift"),
            "the generator must be the seeded xorshift64* of the 01792fa pattern"
        );
        assert!(
            source.contains("const ITERATIONS: usize = 20_000"),
            "the iteration count is pinned, not incidental"
        );
        let golden = crate::repo_root().join("fontkit/tests/golden/A-20.txt");
        assert!(golden.is_file(), "the golden grids are checked in");
    }

    /// §4: no new syscall, no ABI record change — the font needs neither.
    #[test]
    fn the_font_adds_no_syscall_and_no_pointer_record_change() {
        for path in [
            "kernel/src/userland/gfx_surface.rs",
            "kernel/src/userland/gfx_window.rs",
            "kernel/src/userland/gfx_event.rs",
        ] {
            let source = code(path);
            assert!(
                !source.contains("fontkit"),
                "{path}: the font must not become a syscall"
            );
        }
    }

    /// The exact palette values are pinned for the visual probes.
    #[test]
    fn the_palette_has_exact_pins_for_visual_probes() {
        // These are the exact values checked by wmtest probes and compositor.
        // They must match exactly to ensure visual consistency.
        // The test compares local pin values against the canonical theme constants.
        const {
            assert!(DESKTOP == mmpolicy::theme::DESKTOP);
            assert!(DESKTOP_RUN == mmpolicy::theme::DESKTOP_RUN);
            assert!(BORDER == mmpolicy::theme::BORDER);
            assert!(ACCENT == mmpolicy::theme::ACCENT);
            assert!(ACCENT_IDLE == mmpolicy::theme::ACCENT_IDLE);
            assert!(CHIP_ACTIVE == mmpolicy::theme::CHIP_ACTIVE);
            assert!(PANEL == mmpolicy::theme::PANEL);
            assert!(PANEL_RAISED == mmpolicy::theme::PANEL_RAISED);
            assert!(TEXT == mmpolicy::theme::TEXT);
            assert!(TEXT_MUTED == mmpolicy::theme::TEXT_MUTED);
            assert!(TERMINAL_TEXT == mmpolicy::theme::TERMINAL_TEXT);
            assert!(SURFACE_SUNKEN == mmpolicy::theme::SURFACE_SUNKEN);
            assert!(TAB_STRIP == mmpolicy::theme::TAB_STRIP);
            assert!(TAB_ACTIVE == mmpolicy::theme::TAB_ACTIVE);
            assert!(TAB_HOVER == mmpolicy::theme::TAB_HOVER);
            assert!(TAB_SEPARATOR == mmpolicy::theme::TAB_SEPARATOR);
            assert!(NOTE_BG == mmpolicy::theme::NOTE_BG);
            assert!(TEXT_INVERSE == mmpolicy::theme::TEXT_INVERSE);
            assert!(CURSOR_FILL == mmpolicy::theme::CURSOR_FILL);
            assert!(CURSOR_OUTLINE == mmpolicy::theme::CURSOR_OUTLINE);
            assert!(FOCUS_RING == mmpolicy::theme::FOCUS_RING);
        }
    }

    /// The visual modernization uses typed constants, not literal values.
    #[test]
    fn the_visual_modernization_uses_typed_constants() {
        // Verify the compositor's palette imports the typed constants.
        let compositor = code("kernel/src/gfx/compositor.rs");
        for role in [
            "DESKTOP",
            "DESKTOP_RUN",
            "BORDER",
            "ACCENT",
            "ACCENT_IDLE",
            "TEXT",
            "SURFACE_SUNKEN",
            "TERMINAL_TEXT",
            "NOTE_BG",
            "TEXT_INVERSE",
            "CURSOR_FILL",
            "CURSOR_OUTLINE",
        ] {
            assert!(
                compositor.contains(&format!("mmpolicy::theme::{role}")),
                "the compositor must use theme::{role}"
            );
        }
    }

    /// The real geometric gate: rasterize the two proof titles with the font
    /// the kernel links and check the ink cannot collide with **any** pixel
    /// `wmtest` probes on a title bar (rows 0 and 8 included), nor leave the
    /// bar. The probe list is the lane's, not the pin's invention: `wmtest`
    /// assertion 01/03/04/05/06/07 each samples a title bar's background to
    /// prove its focus color, so an AA glyph that grew into one of those
    /// pixels would silently turn the lane red at runtime.
    #[test]
    fn the_real_geometric_gate_rasterize_titles_and_check_ink() {
        const BAR: u32 = mmpolicy::WINDOW_TITLE_HEIGHT;
        const PX: u8 = mmpolicy::theme::TITLE_TEXT_SIZE;
        const INSET: i32 = mmpolicy::theme::TITLE_TEXT_INSET as i32;
        // The narrowest window `wmtest` probes is the 420 px info frame; its
        // title bar is that frame inset by the 2 px border on both sides.
        const BAR_W: i32 = 420 - 2 * mmpolicy::WINDOW_BORDER as i32;
        let font = fontkit::embedded_font().expect("the shipped subset parses");
        let baseline =
            mmpolicy::theme::title_baseline(BAR, font.ascent_px(PX), font.descent_px(PX));
        let mut scratch = fontkit::GlyphBitmap::empty();

        // Every title-bar pixel `wmtest` asserts a color on, as (column, row)
        // local to the title rect (frame origin + 2 px border), with the lane
        // site that samples it.
        const PROBES: [(i32, i32, &str); 5] = [
            (0, 0, "01/07 (72,72): the terminal title's top-left"),
            (
                18,
                0,
                "04/06 (frame.x+20, frame.y+2): title row 0 after a drag",
            ),
            (
                98,
                0,
                "05 (100,2): title row 0 with the frame clamped to (0,0)",
            ),
            (
                198,
                8,
                "03 (560,260): the raised info title bar mid-bar (frame 360,250)",
            ),
            (
                288,
                0,
                "01/03 (650,252): the inactive/active info title row 0",
            ),
        ];

        for title in ["kernel terminal", "Window stack / input"] {
            let mut pen_q6 = 0i32;
            let mut ink_top = i32::MAX;
            let mut ink_bottom = i32::MIN;
            let mut ink: Vec<(i32, i32)> = Vec::new();
            for codepoint in title.chars() {
                font.rasterize(codepoint, PX, &mut scratch)
                    .unwrap_or_else(|error| panic!("{title:?}: {error:?}"));
                if scratch.width > 0 {
                    let origin_x = INSET + (pen_q6 >> 6) + i32::from(scratch.left);
                    let origin_y = baseline - i32::from(scratch.top);
                    ink_top = ink_top.min(origin_y);
                    ink_bottom = ink_bottom.max(origin_y + i32::from(scratch.height));
                    for row in 0..i32::from(scratch.height) {
                        for column in 0..i32::from(scratch.width) {
                            if scratch.coverage_at(column as usize, row as usize) > 0 {
                                ink.push((origin_x + column, origin_y + row));
                            }
                        }
                    }
                }
                pen_q6 += scratch.advance_q6;
            }
            assert!(
                ink_top >= 3,
                "{title:?}: ink starts at bar row {ink_top}; rows 0..2 must stay clear"
            );
            assert!(
                ink_bottom <= BAR as i32,
                "{title:?}: ink ends at {ink_bottom}, past the {BAR}px bar"
            );
            // The run plus its inset stays inside the narrowest title bar.
            let width = (pen_q6 >> 6) + INSET;
            assert!(
                width <= BAR_W,
                "{title:?}: {width} px does not fit the {BAR_W} px note title bar"
            );
            // The load-bearing guard: no glyph may cover a probed background
            // pixel, at any row the lane samples — not only the top rows.
            for (column, row, site) in PROBES {
                assert!(
                    !ink.contains(&(column, row)),
                    "{title:?}: ink covers wmtest's title probe {site} at local ({column},{row})"
                );
                assert!(
                    column < BAR_W,
                    "{title:?}: probe column {column} leaves the {BAR_W} px bar"
                );
            }
        }
        // The inset itself never moves the run left of the title bar.
        const { assert!(INSET > 0 && INSET <= 12) };
    }
}
