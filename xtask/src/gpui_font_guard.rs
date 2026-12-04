//! Direct host-side proof that the ring-3 font is the kernel's font.
//!
//! No source parsing is involved: rustfmt cannot change the result. The array
//! type enforces 128 × 8 bytes and equality checks every byte.

#[cfg(test)]
mod tests {
    // `BASIC_FONTS.get(char)` comes from the `UnicodeFonts` trait; the legacy
    // table is a plain array and needs no trait.
    use font8x8::UnicodeFonts;

    #[test]
    fn gpui_ascii_matches_font8x8_legacy_byte_for_byte() {
        assert_eq!(user_gpui::font::ASCII_8X8, font8x8::legacy::BASIC_LEGACY);
    }

    #[test]
    fn gpui_legacy_and_kernel_ascii_tables_agree_for_all_128_codepoints() {
        for (index, codepoint) in (0u32..=0x7F).enumerate() {
            let character = char::from_u32(codepoint)
                .unwrap_or_else(|| panic!("invalid ASCII scalar U+{codepoint:04X}"));
            let kernel = font8x8::BASIC_FONTS
                .get(character)
                .unwrap_or_else(|| panic!("font8x8 lacks U+{codepoint:04X}"));
            assert_eq!(
                user_gpui::font::ASCII_8X8[index],
                kernel,
                "ring-3/kernel glyph mismatch at U+{codepoint:04X}"
            );
            assert_eq!(
                font8x8::legacy::BASIC_LEGACY[index],
                kernel,
                "font8x8 legacy/unicode glyph mismatch at U+{codepoint:04X}"
            );
        }
    }
}
