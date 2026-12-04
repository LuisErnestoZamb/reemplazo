//! Signed, whole-device-pixel geometry. Negative origins are legal; the canvas
//! clips them rather than wrapping or panicking.

/// The only unit in this subset: one device pixel, **signed**. Shaped after
/// upstream GPUI's number newtype, but fixed to `i32`: no floats or intrinsics.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Pixels(pub i32);

/// Upstream GPUI's `px()` sugar.
pub const fn px(value: i32) -> Pixels {
    Pixels(value)
}

impl core::ops::Add for Pixels {
    type Output = Pixels;

    fn add(self, rhs: Pixels) -> Pixels {
        Pixels(self.0 + rhs.0)
    }
}

impl core::ops::Sub for Pixels {
    type Output = Pixels;

    fn sub(self, rhs: Pixels) -> Pixels {
        Pixels(self.0 - rhs.0)
    }
}

/// Scale a pixel quantity by an integer factor.
impl core::ops::Mul<i32> for Pixels {
    type Output = Pixels;

    fn mul(self, rhs: i32) -> Pixels {
        Pixels(self.0 * rhs)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Point<T> {
    pub x: T,
    pub y: T,
}

/// Component-wise point translation for placing children inside bounds.
impl core::ops::Add for Point<Pixels> {
    type Output = Point<Pixels>;

    fn add(self, rhs: Point<Pixels>) -> Point<Pixels> {
        Point {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Size<T> {
    pub width: T,
    pub height: T,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect<T> {
    pub origin: Point<T>,
    pub size: Size<T>,
}

/// Upstream GPUI spells the painted rectangle `Bounds<T>`; this subset has one
/// rectangle type and aliases it.
pub type Bounds<T> = Rect<T>;

impl Rect<Pixels> {
    /// `origin.x + size.width`, saturating so a hostile extent cannot wrap
    /// into a negative edge.
    pub fn right(self) -> Pixels {
        Pixels(self.origin.x.0.saturating_add(self.size.width.0))
    }

    /// `origin.y + size.height`, saturating.
    pub fn bottom(self) -> Pixels {
        Pixels(self.origin.y.0.saturating_add(self.size.height.0))
    }

    /// Inclusive left/top, exclusive right/bottom.
    pub fn contains(self, x: Pixels, y: Pixels) -> bool {
        x >= self.origin.x && x < self.right() && y >= self.origin.y && y < self.bottom()
    }

    /// Return the non-empty overlap. Disjoint rectangles, empty rectangles,
    /// and rectangles that merely touch on an edge have no intersection.
    pub fn intersection(self, other: Self) -> Option<Self> {
        let left = self.origin.x.max(other.origin.x);
        let top = self.origin.y.max(other.origin.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            return None;
        }
        Some(Rect {
            origin: Point { x: left, y: top },
            size: Size {
                width: right - left,
                height: bottom - top,
            },
        })
    }
}
