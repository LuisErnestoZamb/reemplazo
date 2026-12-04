//! Colour conversion to the native surface word, `0x00RRGGBB`.

/// A colour. Shaped after upstream GPUI's `Rgba`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Rgba { r, g, b, a: 0xFF }
    }

    /// Build from four components. The asymmetric name avoids
    /// `clippy::self_named_constructors` under the crate's `-D warnings` gate.
    pub const fn from_rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Rgba { r, g, b, a }
    }

    /// Return the native surface word. Alpha is deliberately dropped: the
    /// compositor's surface has no blending channel.
    pub const fn to_rgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    pub const fn from_rgb(word: u32) -> Self {
        Rgba {
            r: ((word >> 16) & 0xFF) as u8,
            g: ((word >> 8) & 0xFF) as u8,
            b: (word & 0xFF) as u8,
            a: 0xFF,
        }
    }
}
