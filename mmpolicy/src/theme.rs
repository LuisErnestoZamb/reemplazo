//! The dark-gray theme: one palette, one spacing scale, one interactive-state
//! model — pure constants and invariants.
//!
//! Before this module there were two disagreeing hardcoded sets: the kernel
//! compositor's `kernel/src/gfx/compositor.rs` constants and the tab shell's
//! literals (`userlib`/`user/tabshell/src/lib.rs`). This module is now the
//! single **role** vocabulary both sides name; the kernel already re-exports
//! it, and the ring-3 apps consume it through the same `mmpolicy` symlink in
//! their own repository.
//!
//! # What is ratified here (2026 UI redesign: dark-gray browser-style)
//!
//! * **Chrome surface** (~#1e1e1e near-black gray) for the tab bar and panel.
//! * **Content surfaces** (#111/#000 near-black) for body text areas.
//!   Borders and separators are subtle (#333) for minimal visual noise.
//! * **Accent** is blue ONLY for focus rings and active indicators — the rest
//!   uses neutral dark grays. This is the browser-style aesthetic.
//!
//! # Why contrast lives here
//!
//! "Unify and refine" without a measurable floor is taste. [`contrast_ratio_x100`]
//! is the WCAG 2.x relative-luminance ratio in hundredths, computed from a
//! compile-time sRGB linearization table (no floating point, `no_std`, usable
//! in a `const` context), so `TEXT` on every surface role is a **machine-checked
//! 4.5:1** rather than a promise.

// --- surfaces ---------------------------------------------------------------

/// The desktop the compositor clears to. Pinned by `xtask`'s `wmtest` probe.
pub const DESKTOP: u32 = 0x17_324A;
/// The desktop's horizontal run line — decorative, not a content surface.
pub const DESKTOP_RUN: u32 = 0x21_445F;
/// The chrome bar / tab bar surface. Near-black gray ~#1e1e1e.
pub const PANEL: u32 = 0x1E1E1E;
/// A raised panel above [`PANEL`] (menus, notice cards on dark chrome).
pub const PANEL_RAISED: u32 = 0x2A2A2A;
/// A sunken well that holds running text (the terminal client). Near-black #111.
pub const SURFACE_SUNKEN: u32 = 0x111111;
/// The light note card (the kernel's `About` client).
pub const NOTE_BG: u32 = 0xE7_E2D5;

// --- tab strip --------------------------------------------------------------

/// The band the tabs stand on: near black, so the active tab stands out by
/// lightness alone.
pub const TAB_STRIP: u32 = 0x08_0808;
/// The active tab and the toolbar row it merges with. Deliberately the same
/// word as [`BORDER`], so the compositor's window frame continues the toolbar.
pub const TAB_ACTIVE: u32 = 0x33_3333;
/// An inactive tab, or the new-tab button, under the pointer.
pub const TAB_HOVER: u32 = 0x21_2121;
/// Hairline between two inactive tabs, and the outline of the tab menu.
pub const TAB_SEPARATOR: u32 = 0x4A_4A4A;

// --- content ----------------------------------------------------------------

/// Primary text on dark chrome. Light gray near-white.
pub const TEXT: u32 = 0xF4_F7FA;
/// Secondary text on dark chrome (labels, hints, inactive captions). Muted gray.
pub const TEXT_MUTED: u32 = 0xA9_A9A9;
/// Text on the light note card.
pub const TEXT_INVERSE: u32 = 0x25_2A30;
/// Terminal output.
pub const TERMINAL_TEXT: u32 = 0xB7_E3C0;

// --- accents, borders, states ----------------------------------------------

/// The focus/active accent — BLUE for active tab and focus ring.
pub const ACCENT: u32 = 0x22_66AA;
/// The same role, unfocused.
pub const ACCENT_IDLE: u32 = 0x46_5565;
/// The active tab chip (blue accent).
pub const CHIP_ACTIVE: u32 = 0x22_66AA;
/// Hover state for the active tab chip — darker than base so TEXT clears 4.5:1.
pub const CHIP_ACTIVE_HOVER: u32 = press(CHIP_ACTIVE);
/// Destructive/danger affordance (close buttons, destructive actions).
/// Darker than typical red-500 so TEXT clears 4.5:1 on it.
pub const DANGER: u32 = 0xB9_1C1C;
/// Window borders and separators — subtle #333.
pub const BORDER: u32 = 0x33_3333;
/// The focus ring drawn around a keyboard-focused control.
/// Blue accent, visible on both dark and light surfaces.
pub const FOCUS_RING: u32 = 0x5DA8FF;

/// Pointer fill.
pub const CURSOR_FILL: u32 = 0xFF_FFFF;
/// Pointer outline.
pub const CURSOR_OUTLINE: u32 = 0x00_0000;

/// Shadow color; the alpha comes from [`SHADOW_ALPHA`].
pub const SHADOW: u32 = 0x00_0000;
/// Heaviest shadow alpha (of 255) at the panel edge.
pub const SHADOW_ALPHA: u8 = 0x60;

// --- spacing scale ----------------------------------------------------------

/// 2 px: hairline gaps, focus-ring inset.
pub const SPACE_XS: u32 = 2;
/// 4 px: the small step.
pub const SPACE_S: u32 = 4;
/// 8 px: the default gap and content inset.
pub const SPACE_M: u32 = 8;
/// 12 px: the comfortable step.
pub const SPACE_L: u32 = 12;
/// 16 px: the section step.
pub const SPACE_XL: u32 = 16;

/// Panel corner radius for the rounded-panel primitive.
pub const RADIUS: u32 = 4;
/// Left inset of a window's title text inside its title bar.
pub const TITLE_TEXT_INSET: u32 = 8;
/// Left inset of the chrome bar's first chip.
pub const BAR_INSET: u32 = 8;
/// Horizontal padding inside a chip.
pub const CHIP_PAD_X: u32 = 10;
/// Smallest chip that can hold an icon plus one glyph.
pub const MIN_CHIP_W: u32 = 36;

// --- type scale -------------------------------------------------------------

/// Window title text, in pixels (the compositor's antialiased title path).
pub const TITLE_TEXT_SIZE: u8 = 15;

/// Baseline of one line inside an `bar_height`-tall bar: the line box
/// (`ascent + descent`) is centered and the baseline sits `ascent` below the
/// box's top. Saturating, so a hostile metric cannot underflow a title bar.
pub const fn title_baseline(bar_height: u32, ascent: i32, descent: i32) -> i32 {
    let line = ascent.saturating_add(descent);
    (bar_height as i32)
        .saturating_sub(line)
        .saturating_div(2)
        .saturating_add(ascent)
}
/// UI/body text in ring-3 chrome.
pub const UI_TEXT_SIZE: u8 = 13;
/// Caption/hint text.
pub const CAPTION_TEXT_SIZE: u8 = 11;

// --- interactive states -----------------------------------------------------

const fn channel(color: u32, shift: u32) -> u32 {
    (color >> shift) & 0xFF
}

const fn blend_channel(from: u32, to: u32, percent: u32) -> u32 {
    // Rounded integer interpolation; `percent` is a compile-time constant
    // between 0 and 100 at every call site.
    (from * (100 - percent) + to * percent + 50) / 100
}

/// Move `from` toward `to` by `percent` (0..=100), channel by channel.
pub const fn blend(from: u32, to: u32, percent: u32) -> u32 {
    (blend_channel(channel(from, 16), channel(to, 16), percent) << 16)
        | (blend_channel(channel(from, 8), channel(to, 8), percent) << 8)
        | blend_channel(channel(from, 0), channel(to, 0), percent)
}

/// Lighten toward white (a hovered control).
pub const fn lighten(color: u32, percent: u32) -> u32 {
    blend(color, 0xFF_FFFF, percent)
}

/// Darken toward black (a pressed control).
pub const fn darken(color: u32, percent: u32) -> u32 {
    blend(color, 0x00_0000, percent)
}

/// Hover: +12% toward white.
pub const fn hover(base: u32) -> u32 {
    lighten(base, 12)
}

/// Pressed: -12% toward black.
pub const fn press(base: u32) -> u32 {
    darken(base, 12)
}

/// Focused: +40% toward [`FOCUS_RING`], so the state reads as "selected",
/// not merely "lighter" — and stays distinct even when `base` is [`ACCENT`].
pub const fn focus(base: u32) -> u32 {
    blend(base, FOCUS_RING, 40)
}

// --- contrast ---------------------------------------------------------------

/// sRGB channel linearization × 10 000 (WCAG 2.x §relative luminance).
///
/// `LINEAR[c] = round(10000 * ((c/255 + 0.055)/1.055)^2.4)` for
/// `c/255 > 0.03928`, and `round(10000 * (c/255)/12.92)` below it.
#[rustfmt::skip]
const LINEAR: [u16; 256] = [
        0,     3,     6,     9,    12,    15,    18,    21,
       24,    27,    30,    33,    37,    40,    44,    48,
       52,    56,    60,    65,    70,    75,    80,    86,
       91,    97,   103,   110,   116,   123,   130,   137,
      144,   152,   160,   168,   176,   185,   194,   203,
      212,   222,   232,   242,   252,   262,   273,   284,
      296,   307,   319,   331,   343,   356,   369,   382,
      395,   409,   423,   437,   452,   467,   482,   497,
      513,   529,   545,   561,   578,   595,   612,   630,
      648,   666,   685,   704,   723,   742,   762,   782,
      802,   823,   844,   865,   887,   908,   931,   953,
      976,   999,  1022,  1046,  1070,  1095,  1119,  1144,
     1170,  1195,  1221,  1248,  1274,  1301,  1329,  1356,
     1384,  1413,  1441,  1470,  1500,  1529,  1559,  1590,
     1620,  1651,  1683,  1714,  1746,  1779,  1812,  1845,
     1878,  1912,  1946,  1981,  2016,  2051,  2086,  2122,
     2159,  2195,  2232,  2270,  2307,  2346,  2384,  2423,
     2462,  2502,  2542,  2582,  2623,  2664,  2705,  2747,
     2789,  2831,  2874,  2918,  2961,  3005,  3050,  3095,
     3140,  3185,  3231,  3278,  3325,  3372,  3419,  3467,
     3515,  3564,  3613,  3663,  3712,  3763,  3813,  3864,
     3916,  3968,  4020,  4072,  4125,  4179,  4233,  4287,
     4342,  4397,  4452,  4508,  4564,  4621,  4678,  4735,
     4793,  4851,  4910,  4969,  5029,  5089,  5149,  5210,
     5271,  5333,  5395,  5457,  5520,  5583,  5647,  5711,
     5776,  5841,  5906,  5972,  6038,  6105,  6172,  6240,
     6308,  6376,  6445,  6514,  6584,  6654,  6724,  6795,
     6867,  6939,  7011,  7084,  7157,  7231,  7305,  7379,
     7454,  7529,  7605,  7682,  7758,  7835,  7913,  7991,
     8070,  8148,  8228,  8308,  8388,  8469,  8550,  8632,
     8714,  8796,  8879,  8963,  9047,  9131,  9216,  9301,
     9387,  9473,  9560,  9647,  9734,  9823,  9911, 10000,
];

/// WCAG relative luminance of an `0x00RRGGBB` word, in 1/10 000 units.
pub const fn luminance(color: u32) -> u32 {
    let red = LINEAR[channel(color, 16) as usize] as u32;
    let green = LINEAR[channel(color, 8) as usize] as u32;
    let blue = LINEAR[channel(color, 0) as usize] as u32;
    (2126 * red + 7152 * green + 722 * blue) / 10_000
}

/// WCAG contrast ratio × 100 (`450` is 4.5:1). Symmetric in its arguments.
pub const fn contrast_ratio_x100(first: u32, second: u32) -> u32 {
    let a = luminance(first);
    let b = luminance(second);
    let (high, low) = if a >= b { (a, b) } else { (b, a) };
    ((high + 500) * 100) / (low + 500)
}

/// The floor every content role must clear against its surface (4.5:1, WCAG AA
/// for normal text).
pub const CONTRAST_FLOOR_X100: u32 = 450;

/// Compile-time guarantee: TEXT on CHIP_ACTIVE_HOVER clears 4.5:1 (H1 fix).
const _: () = assert!(contrast_ratio_x100(TEXT, CHIP_ACTIVE_HOVER) >= CONTRAST_FLOOR_X100);

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time invariants: theme values are defined for the UI redesign.
    /// New dark-gray palette with blue accents only for focus/active.
    #[test]
    fn the_ui_redesign_palette_is_consistent() {
        const {
            // Chrome is near-black gray ~#1e1e1e
            assert!(PANEL == 0x1E1E1E);
            // Raised panel slightly lighter
            assert!(PANEL_RAISED == 0x2A2A2A);
            // Content is near-black #111
            assert!(SURFACE_SUNKEN == 0x111111);
            // Border is subtle #333
            assert!(BORDER == 0x333333);
            // Blue accent for focus/active
            assert!(ACCENT == 0x2266AA);
            assert!(ACCENT_IDLE == 0x465565);
            assert!(CHIP_ACTIVE == 0x2266AA);
            // Hover for active chip is press(CHIP_ACTIVE) so TEXT clears 4.5:1 (H1)
            assert!(CHIP_ACTIVE_HOVER == press(CHIP_ACTIVE));
            // Destructive/danger affordance (darker so TEXT clears 4.5:1)
            assert!(DANGER == 0xB91C1C);
            // Focus ring is lighter blue for visibility
            assert!(FOCUS_RING == 0x5DA8FF);
            // Tab strip: near-black band, active tab continuous with the frame
            assert!(TAB_STRIP == 0x080808);
            assert!(TAB_ACTIVE == 0x333333);
            assert!(TAB_ACTIVE == BORDER);
            assert!(TAB_HOVER == 0x212121);
            assert!(TAB_SEPARATOR == 0x4A4A4A);
            // Text is light gray near-white
            assert!(TEXT == 0xF4F7FA);
            // Terminal text is cyan-ish for contrast
            assert!(TERMINAL_TEXT == 0xB7E3C0);
            // Muted text is gray
            assert!(TEXT_MUTED == 0xA9A9A9);
        }
    }

    /// Four states must be four distinct words for every interactive role, so
    /// a hover can never be mistaken for a press (packet 50 increment 2).
    #[test]
    fn hover_press_and_focus_differ_from_the_base_and_each_other() {
        const INTERACTIVE: [(&str, u32); 8] = [
            ("ACCENT", ACCENT),
            ("ACCENT_IDLE", ACCENT_IDLE),
            ("CHIP_ACTIVE", CHIP_ACTIVE),
            ("CHIP_ACTIVE_HOVER", CHIP_ACTIVE_HOVER),
            ("DANGER", DANGER),
            ("PANEL", PANEL),
            ("PANEL_RAISED", PANEL_RAISED),
            ("BORDER", BORDER),
        ];
        for (name, base) in INTERACTIVE {
            let states = [base, hover(base), press(base), focus(base)];
            for first in 0..states.len() {
                for second in first + 1..states.len() {
                    assert_ne!(
                        states[first], states[second],
                        "{name}: state {first} equals state {second}"
                    );
                }
            }
        }
        // The active and inactive title roles are never the same word.
        const { assert!(ACCENT != ACCENT_IDLE) };
    }

    /// The state deltas must keep the hue recognizable: a hovered accent stays
    /// closer to its base than to white, and a pressed one stays closer to its
    /// base than to black.
    #[test]
    fn the_state_deltas_are_restrained() {
        const {
            assert!(blend(ACCENT, ACCENT, 50) == ACCENT);
            assert!(lighten(ACCENT, 0) == ACCENT);
            assert!(lighten(ACCENT, 100) == 0xFFFFFF);
            assert!(darken(ACCENT, 100) == 0x000000);
            // Hover is lighter, press is darker, and neither reverses polarity.
            assert!(luminance(hover(ACCENT)) > luminance(ACCENT));
            assert!(luminance(press(ACCENT)) < luminance(ACCENT));
            assert!(luminance(hover(ACCENT)) < luminance(0xFFFFFF));
            assert!(luminance(press(ACCENT)) > 0);
            // Blending is monotone in the percentage.
            assert!(luminance(lighten(ACCENT, 10)) < luminance(lighten(ACCENT, 20)));
        }
    }

    /// Every content role clears 4.5:1 on every surface it is drawn on.
    #[test]
    fn every_content_role_clears_the_contrast_floor() {
        const SURFACES: [(&str, u32); 10] = [
            ("TAB_STRIP", TAB_STRIP),
            ("TAB_ACTIVE", TAB_ACTIVE),
            ("TAB_HOVER", TAB_HOVER),
            ("DESKTOP", DESKTOP),
            ("PANEL", PANEL),
            ("PANEL_RAISED", PANEL_RAISED),
            ("ACCENT", ACCENT),
            ("ACCENT_IDLE", ACCENT_IDLE),
            ("CHIP_ACTIVE", CHIP_ACTIVE),
            ("CHIP_ACTIVE_HOVER", CHIP_ACTIVE_HOVER),
        ];
        for (surface_name, surface) in SURFACES {
            let ratio = contrast_ratio_x100(TEXT, surface);
            assert!(
                ratio >= CONTRAST_FLOOR_X100,
                "TEXT on {surface_name}: {ratio}/100 < 450"
            );
        }
        // `TEXT_MUTED` is chrome text for dark panels only; it is not a role
        // for the accent bar.
        const MUTED_SURFACES: [(&str, u32); 6] = [
            ("TAB_STRIP", TAB_STRIP),
            ("TAB_ACTIVE", TAB_ACTIVE),
            ("TAB_HOVER", TAB_HOVER),
            ("DESKTOP", DESKTOP),
            ("PANEL", PANEL),
            ("PANEL_RAISED", PANEL_RAISED),
        ];
        // DANGER is a surface for destructive buttons; TEXT on it must clear 4.5:1.
        const {
            assert!(contrast_ratio_x100(TEXT, DANGER) >= CONTRAST_FLOOR_X100);
        }
        for (surface_name, surface) in MUTED_SURFACES {
            let ratio = contrast_ratio_x100(TEXT_MUTED, surface);
            assert!(
                ratio >= CONTRAST_FLOOR_X100,
                "TEXT_MUTED on {surface_name}: {ratio}/100 < 450"
            );
        }
        const {
            assert!(contrast_ratio_x100(TERMINAL_TEXT, SURFACE_SUNKEN) >= CONTRAST_FLOOR_X100);
            // The ring-3 desktop presenter's body mapping: its default cell
            // surface is `SURFACE_SUNKEN` and its text is `TEXT` — the same
            // 4.5:1 floor as every other content role.
            assert!(contrast_ratio_x100(TEXT, SURFACE_SUNKEN) >= CONTRAST_FLOOR_X100);
            // Focus ring on PANEL and ACCENT must be visible
            assert!(contrast_ratio_x100(FOCUS_RING, PANEL) >= 300);
            assert!(contrast_ratio_x100(FOCUS_RING, ACCENT) >= 200);
            // TEXT_INVERSE (title text) on NOTE_BG must pass 4.5:1
            assert!(contrast_ratio_x100(TEXT_INVERSE, NOTE_BG) >= CONTRAST_FLOOR_X100);
            // A border is subtle (not text); it has to be visually separable
            // #333 on #1E1E1E gives ~132:1 ratio
            assert!(contrast_ratio_x100(BORDER, PANEL) >= 120);
            // The active tab, a hovered tab and a separator read on the band.
            assert!(contrast_ratio_x100(TAB_ACTIVE, TAB_STRIP) >= 150);
            assert!(contrast_ratio_x100(TAB_HOVER, TAB_STRIP) >= 120);
            assert!(contrast_ratio_x100(TAB_SEPARATOR, TAB_STRIP) >= 200);
            // The desktop run line is decorative; text on it must still pass.
            assert!(contrast_ratio_x100(TEXT, DESKTOP_RUN) >= CONTRAST_FLOOR_X100);
        }
    }

    #[test]
    fn the_contrast_math_is_sane() {
        const {
            assert!(luminance(0x000000) == 0);
            assert!(luminance(0xFFFFFF) == 10_000);
            assert!(contrast_ratio_x100(0xFFFFFF, 0x000000) == 2100);
            assert!(contrast_ratio_x100(0x123456, 0x123456) == 100);
            assert!(
                contrast_ratio_x100(0xFFFFFF, 0x000000) == contrast_ratio_x100(0x000000, 0xFFFFFF)
            );
            assert!(contrast_ratio_x100(0x808080, 0x000000) < 2100);
            assert!(contrast_ratio_x100(0x808080, 0x000000) > 100);
        }
    }

    /// One spacing scale, strictly increasing, and the chrome geometry fits
    /// inside the window-title height it was designed for.
    #[test]
    fn the_spacing_scale_is_ordered() {
        const {
            assert!(SPACE_XS < SPACE_S);
            assert!(SPACE_S < SPACE_M);
            assert!(SPACE_M < SPACE_L);
            assert!(SPACE_L < SPACE_XL);
            assert!(SPACE_M == SPACE_S * 2);
            assert!(RADIUS <= SPACE_M);
            assert!(SPACE_XS <= RADIUS);
            // The title text, its inset and the bar's padding fit the title
            // bar (`WINDOW_TITLE_HEIGHT` is 22) with a hairline to spare.
            assert!((TITLE_TEXT_SIZE as u32) + 2 * SPACE_XS <= crate::WINDOW_TITLE_HEIGHT);
            assert!(TITLE_TEXT_INSET >= SPACE_S && TITLE_TEXT_INSET <= SPACE_M);
            assert!(BAR_INSET >= SPACE_S);
            assert!(CHIP_PAD_X >= SPACE_M);
        }
    }

    /// Eight chips plus their gaps fit the narrowest supported framebuffer
    /// width (800 px), which is the tab shell's real constraint.
    #[test]
    fn the_bar_fits_eight_chips_at_the_narrowest_width() {
        const CHIPS: u32 = 8;
        const NEEDED: u32 = 2 * BAR_INSET + CHIPS * MIN_CHIP_W + (CHIPS - 1) * SPACE_S;
        const { assert!(NEEDED <= 800) };
        // No two chips overlap when laid out from the inset.
        let x = |index: u32| BAR_INSET + index * (MIN_CHIP_W + SPACE_S);
        for index in 1..CHIPS {
            assert_eq!(
                x(index - 1) + MIN_CHIP_W + SPACE_S,
                x(index),
                "chip {index} overlaps its neighbour"
            );
        }
    }

    /// The title baseline centers the line box and stays inside the bar.
    #[test]
    fn the_title_baseline_centers_the_line_box() {
        const BAR: u32 = crate::WINDOW_TITLE_HEIGHT;
        // DejaVu at 15 px: ascent 13, descent 3 (the real numbers come from
        // `fontkit`; these are the pinned ones the kernel probe uses).
        const { assert!(title_baseline(BAR, 13, 3) == 16) };
        // A taller line box moves the baseline down, a shorter one up, and the
        // baseline always leaves room for both metrics.
        assert!(title_baseline(BAR, 10, 2) < title_baseline(BAR, 13, 3));
        assert!(title_baseline(BAR, 13, 3) > 13);
        assert!(title_baseline(BAR, 40, 10) >= 0);
    }

    #[test]
    fn the_type_scale_is_ordered() {
        const {
            assert!(CAPTION_TEXT_SIZE < UI_TEXT_SIZE);
            assert!(UI_TEXT_SIZE < TITLE_TEXT_SIZE);
        }
    }
}
