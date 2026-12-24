//! Direct-colour pixel layouts a boot loader may hand over (issue #34).
//!
//! The kernel draws in one format, `0x00RRGGBB` in a little-endian `u32`.
//! Every other layout is reached by converting each pixel as it is copied.

/// One colour channel: its lowest bit in the pixel, and its width in bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Channel {
    pub position: u8,
    pub size: u8,
}

/// Where the three channels sit in a pixel of `bytes` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbLayout {
    pub bytes: usize,
    pub red: Channel,
    pub green: Channel,
    pub blue: Channel,
}

impl RgbLayout {
    /// The format the kernel draws in: `0x00RRGGBB`.
    pub const NATIVE: Self = Self {
        bytes: 4,
        red: Channel {
            position: 16,
            size: 8,
        },
        green: Channel {
            position: 8,
            size: 8,
        },
        blue: Channel {
            position: 0,
            size: 8,
        },
    };

    /// Check a loader's description. `None` for a depth other than 15, 16,
    /// 24 or 32 bits, or a channel that is empty, wider than eight bits,
    /// outside the pixel or on top of another one.
    pub fn new(bits: u32, red: Channel, green: Channel, blue: Channel) -> Option<Self> {
        if !matches!(bits, 15 | 16 | 24 | 32) {
            return None;
        }
        let mut used = 0u32;
        for channel in [red, green, blue] {
            let end = u32::from(channel.position) + u32::from(channel.size);
            if !(1..=8).contains(&channel.size) || end > bits {
                return None;
            }
            let mask = ((1u32 << channel.size) - 1) << channel.position;
            if used & mask != 0 {
                return None;
            }
            used |= mask;
        }
        Some(RgbLayout {
            bytes: bits.div_ceil(8) as usize,
            red,
            green,
            blue,
        })
    }

    /// Is this the format the kernel draws in, so no conversion is needed?
    pub fn is_native(&self) -> bool {
        *self == Self::NATIVE
    }

    /// Convert one `0x00RRGGBB` pixel. The low `bytes` bytes, little-endian,
    /// are what the framebuffer stores.
    pub fn pack(&self, rgb: u32) -> u32 {
        let put = |value: u32, channel: Channel| {
            ((value & 0xFF) >> (8 - channel.size)) << channel.position
        };
        put(rgb >> 16, self.red) | put(rgb >> 8, self.green) | put(rgb, self.blue)
    }

    /// The `0x00RRGGBB` colour a stored pixel shows. Full intensity in a
    /// narrow channel comes back as `0xFF`.
    pub fn unpack(&self, pixel: u32) -> u32 {
        let get = |channel: Channel| {
            let max = (1u32 << channel.size) - 1;
            (pixel >> channel.position & max) * 0xFF / max
        };
        get(self.red) << 16 | get(self.green) << 8 | get(self.blue)
    }

    /// The closest this layout gets to `rgb`: what a pixel written with that
    /// colour reads back as.
    pub fn shown(&self, rgb: u32) -> u32 {
        self.unpack(self.pack(rgb))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(bits: u32, channels: [(u8, u8); 3]) -> Option<RgbLayout> {
        let [red, green, blue] = channels.map(|(position, size)| Channel { position, size });
        RgbLayout::new(bits, red, green, blue)
    }

    #[test]
    fn the_common_layouts_convert() {
        let rgb565 = layout(16, [(11, 5), (5, 6), (0, 5)]).unwrap();
        assert_eq!(rgb565.bytes, 2);
        assert_eq!(rgb565.pack(0xFF_FFFF), 0xFFFF);
        assert_eq!(rgb565.pack(0xFF_0000), 0xF800);
        assert_eq!(rgb565.pack(0x00_FF00), 0x07E0);
        assert_eq!(rgb565.pack(0x00_00FF), 0x001F);

        let rgb555 = layout(15, [(10, 5), (5, 5), (0, 5)]).unwrap();
        assert_eq!((rgb555.bytes, rgb555.pack(0xFF_FFFF)), (2, 0x7FFF));

        let rgb888 = layout(24, [(16, 8), (8, 8), (0, 8)]).unwrap();
        assert_eq!((rgb888.bytes, rgb888.pack(0x12_3456)), (3, 0x12_3456));
        assert!(!rgb888.is_native());

        let bgrx = layout(32, [(0, 8), (8, 8), (16, 8)]).unwrap();
        assert_eq!(bgrx.pack(0x12_3456), 0x56_3412);
        assert!(!bgrx.is_native());
    }

    #[test]
    fn only_the_kernels_own_format_is_native() {
        assert!(layout(32, [(16, 8), (8, 8), (0, 8)]).unwrap().is_native());
        assert!(!layout(32, [(24, 8), (16, 8), (8, 8)]).unwrap().is_native());
    }

    #[test]
    fn a_pixel_reads_back_as_the_colour_shown() {
        let rgb565 = layout(16, [(11, 5), (5, 6), (0, 5)]).unwrap();
        assert_eq!(rgb565.shown(0xFF_FFFF), 0xFF_FFFF);
        assert_eq!(rgb565.shown(0), 0);
        let rgb888 = layout(24, [(16, 8), (8, 8), (0, 8)]).unwrap();
        for rgb in [0, 0x12_3456, 0x33_3333, 0xFF_FFFF] {
            assert_eq!(rgb888.shown(rgb), rgb);
            // Writing back what was read changes nothing.
            assert_eq!(rgb565.shown(rgb565.shown(rgb)), rgb565.shown(rgb));
        }
        // Bits that belong to no channel are ignored.
        assert_eq!(RgbLayout::NATIVE.unpack(0xAB12_3456), 0x12_3456);
    }

    #[test]
    fn a_broken_description_is_refused() {
        for (bits, channels) in [
            (8, [(5, 3), (2, 3), (0, 2)]),
            (16, [(11, 5), (5, 6), (0, 0)]),
            (16, [(11, 6), (5, 6), (0, 5)]),
            (24, [(16, 9), (8, 8), (0, 8)]),
            (32, [(16, 8), (12, 8), (0, 8)]),
            (32, [(255, 8), (8, 8), (0, 8)]),
        ] {
            assert_eq!(layout(bits, channels), None, "{bits} {channels:?}");
        }
    }
}
