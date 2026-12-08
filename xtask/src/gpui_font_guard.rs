//! Host-side proof that ring-3 text is the shared antialiased font.
//!
//! The old guard compared the 8×8 `font8x8` table byte-for-byte — it pinned
//! the **DOS look** the operator rejected. Ring-3 now rasterizes through the
//! kernel-repo `fontkit` crate (D-56 shared-crate pattern), so the proof reads
//! the shipped userland sources and refuses a regression to the bitmap path.
//! The executable proof (parse + AA ink) is `cargo test --manifest-path
//! user/gpui/Cargo.toml`, which owns a host `Canvas` (userland is a sibling
//! checkout; xtask does not link a second copy of its dependency graph).

#[cfg(test)]
mod tests {
    fn userland_file(root: &std::path::Path, relative: &str) -> String {
        let uroot = crate::lane_common::userland_root(root)
            .unwrap_or_else(|_| root.join("vendor/userland"));
        let path = uroot.join(relative);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
    }

    #[test]
    fn ring3_text_rasterizes_through_the_shared_fontkit() {
        let root = crate::repo_root();
        let font = userland_file(&root, "user/gpui/src/font.rs");
        assert!(
            font.contains("pub struct AaFont"),
            "the ring-3 text path must own the AA rasterizer"
        );
        assert!(font.contains("fontkit::embedded_font()"));
        assert!(font.contains("GlyphBitmap"));
        assert!(
            !font.contains("ASCII_8X8"),
            "the DOS 8x8 bitmap table must be gone, not merely unused"
        );

        let canvas = userland_file(&root, "user/gpui/src/canvas.rs");
        assert!(
            canvas.contains("fontkit::blend_over("),
            "coverage must be blended source-over, never thresholded"
        );
        assert!(canvas.contains("draw_text_sized("));
        assert!(
            !canvas.contains("glyph_row("),
            "no bitmap-row raster path may remain"
        );

        let cargo = userland_file(&root, "user/gpui/Cargo.toml");
        assert!(cargo.contains("fontkit = { path = \"../../../reemplazo/fontkit\" }"));
        assert!(cargo.contains("mmpolicy = { path = \"../../../reemplazo/mmpolicy\" }"));
    }
}
