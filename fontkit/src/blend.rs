//! Source-over blending for `0x00RRGGBB` words.
//!
//! The compositor's surface has no alpha channel (`kernel/src/gfx/surface.rs`
//! stores opaque `u32`s), so antialiasing is a per-pixel **source-over blend**
//! of the glyph color with the pixel already in the surface. The arithmetic is
//! exact integer math with a rounded `+127` bias, so `coverage == 0` returns the
//! destination byte-for-byte and `coverage == 255` returns the source.

/// Blend `fg` over `bg` with `coverage` (`0 = background`, `255 = foreground`).
pub const fn blend_over(coverage: u8, fg: u32, bg: u32) -> u32 {
    const fn mix(foreground: u32, background: u32, alpha: u32) -> u32 {
        (foreground * alpha + background * (255 - alpha) + 127) / 255
    }
    let alpha = coverage as u32;
    let red = mix((fg >> 16) & 0xFF, (bg >> 16) & 0xFF, alpha);
    let green = mix((fg >> 8) & 0xFF, (bg >> 8) & 0xFF, alpha);
    let blue = mix(fg & 0xFF, bg & 0xFF, alpha);
    (red << 16) | (green << 8) | blue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_and_full_coverage_are_the_endpoints() {
        for fg in [0x000000, 0xFFFFFF, 0x2266AA, 0xB7E3C0] {
            for bg in [0x000000, 0xFFFFFF, 0x17324A, 0x080D12] {
                assert_eq!(blend_over(0, fg, bg), bg, "zero coverage is a no-op");
                assert_eq!(blend_over(255, fg, bg), fg, "full coverage is the source");
            }
        }
    }

    #[test]
    fn half_coverage_is_the_rounded_midpoint() {
        // 0x00 over 0xFF at half alpha rounds to 0x7F (127.5 → 128? no: the
        // bias rounds .5 up only when the numerator is odd; 255*127+127=32512,
        // /255 = 127.5 → 127 because the bias is added before the divide).
        assert_eq!(blend_over(128, 0x000000, 0xFFFFFF), 0x7F7F7F);
        assert_eq!(blend_over(128, 0xFFFFFF, 0x000000), 0x808080);
        assert_eq!(blend_over(128, 0x000000, 0x000000), 0x000000);
        assert_eq!(blend_over(128, 0xFFFFFF, 0xFFFFFF), 0xFFFFFF);
    }

    #[test]
    fn channels_blend_independently() {
        assert_eq!(blend_over(255, 0x102030, 0xAABBCC), 0x102030);
        assert_eq!(blend_over(0, 0x102030, 0xAABBCC), 0xAABBCC);
        // Only red differs: green and blue must land on the background value.
        let blended = blend_over(64, 0xFF0000, 0x00FF00);
        assert_eq!(blended, 0x40BF00);
    }
}
