//! Apple appletouch **geyser 3/4** raw sensor parser — the pure, host-testable
//! half of the trackpad milestone (packet 47; the packet's §0(d) correction
//! of the original dispatch premise).
//!
//! The MacBook2,1's built-in trackpad is interface 1 of the `05ac:021b`
//! composite: Apple's vendor-specific *geyser* protocol, not a HID boot mouse
//! (the 2026-12-06 live capture, `appletouch-evidence.md`). This module ports
//! the report decode from Linux `drivers/input/mouse/appletouch.c`'s
//! `atp_complete_geyser_3_4()` — the callback `geyser4_info` (and
//! `geyser3_info`) selects for product IDs `021a`/`021b`/`021c`
//! (`appletouch.c:86-93,127-134`).
//!
//! **What the report is.** One 64-byte interrupt-IN report (`datalen = 64`).
//! It is **not** packed 10-bit data: each live sensor is one signed byte at a
//! fixed offset, with one unused byte between every pair
//! (`appletouch.c:667-683`):
//!
//! ```text
//! -, Y1, Y2, -, Y3, Y4, -, ..., -, X1, X2, -, X3, X4, ...
//! ```
//!
//! - **X** — 10 pairs, `xy[2k] = data[20+3k]`, `xy[2k+1] = data[21+3k]`
//!   (bytes 20..48; Linux's `j = 19; i += 2; j += 3` loop).
//! - **Y** — 5 pairs, `xy[26+2k] = data[2+3k]`, `xy[27+2k] = data[3+3k]`
//!   (bytes 2..15; Linux's `j = 1; i += 2; j += 3` loop).
//! - `ATP_XSENSORS 26` / `ATP_YSENSORS 16` are **array maxima**, not live
//!   sensor counts: `geyser4_info` has `xsensors = 20`, `ysensors = 10`,
//!   `xfact = yfact = 64`, `fuzz = 0` (`appletouch.c:86-93`).
//!
//! **The pipeline** (each step is a faithful port unless marked):
//!
//! 1. `reorder` — the two loops above; the untouched maxima cells stay zero.
//! 2. `BASE_UPDATE` (`data[63] & 0x04`) re-captures the untouched-pad base
//!    and emits nothing (`appletouch.c:687-694`). Unlike geyser 1/2 there is
//!    **no first-sample `valid` guard**: a fresh state starts at zero and the
//!    rebind's `BASE_UPDATE` report seeds it.
//! 3. Difference against the base, signed-8-bit round-robin wrap (±127) and
//!    the "prevent down drifting" clamp (`appletouch.c:696-710`). geyser 3/4
//!    **assigns** `xy_acc`, it never accumulates frame-to-frame.
//! 4. `calculate_abs` per axis: threshold-5 hump counting (the `i == 0`
//!    first-sensor count and the "drop > threshold" descent rule included),
//!    four `(prev + 2·cur + next)/4` smoothing passes over a 4-zero-padded
//!    array, and the `pcum · fact / psum` centroid (`appletouch.c:332-429`).
//!    Linux calls it with the **array maxima**: `(0, ATP_XSENSORS)` and
//!    `(ATP_XSENSORS, ATP_YSENSORS)` — offsets 0/26, counts 26/16, *not* the
//!    live 20/10 (`appletouch.c:714-717`). The port matches those counts; it
//!    is numerically identical to 20/10 because the reorder never writes the
//!    maxima cells, and a test pins that equivalence on the captured
//!    prefixes rather than leaving the assumption unstated.
//!    **Deviation:** `pcum`/`psum` are `i64` here — the C `int` form
//!    overflows at maximum pressure (`pcum·fact` reaches ~1.2e10) and only
//!    survives by wrapping. The quotient is identical for real inputs, and
//!    a test pins a max-pressure vector against an independent `i128`
//!    reference.
//! 5. The finger gate + 7/8 EMA: emit only when `x != 0 && y != 0 &&
//!    fingers == fingers_old`; inside, skip the *output* while `x_old == -1`
//!    (the seed report), else `x = (x_old·7 + x) >> 3`; release (`!x && !y`)
//!    resets the base and the accumulator (`appletouch.c:721-759`). Linux's
//!    `x == 0` sentinel is kept, not "fixed".
//! 6. **Relative deltas** (this crate's sink is a 16-slot relative queue, not
//!    an evdev absolute axis): `dx = x − last_x`, `dy = Y_SIGN · (y −
//!    last_y)`, `left = data[63] & 0x01`. `last_x/y` seed on the first
//!    emitted position (no event); an event is produced only when the
//!    position moved or the button bit changed. `Y_SIGN` is the one constant
//!    the hardware gate settles (packet 47 §2-6).
//!
//! **Sources.** Linux `appletouch.c` (read in full for this port; the file is
//! `torvalds/linux/drivers/input/mouse/appletouch.c`) and the operator's live
//! usbmon captures: `tpcap.bin` (the init sequence) and `tpcap2.bin`
//! (11,606 interrupt-IN completions ≈ 200 Hz, each line carrying the first
//! 32 of the 64 bytes). The eight prefixes below are the capture's first
//! eight completed reports, byte for byte; the *tail* (bytes 32..63) was not
//! captured, so the vector tests zero-extend it and assert **only** the
//! prefix-derived cells — never a value the capture does not contain.
//!
//! 100% safe code (this crate is `#![forbid(unsafe_code)]`); no allocation,
//! no hardware, no clock — which is what makes a pure parser worth testing
//! on the host.

use crate::Error;

// ---------------------------------------------------------------------------
// Constants (appletouch.c:146-192, geyser4_info :86-93)
// ---------------------------------------------------------------------------

/// `ATP_XSENSORS` — array maximum, not the live count.
pub const XSENSORS: usize = 26;
/// `ATP_YSENSORS` — array maximum, not the live count.
pub const YSENSORS: usize = 16;
/// Live sensor cells carried by one report (`xsensors + ysensors`).
pub const SENSORS: usize = XSENSORS + YSENSORS;
/// Live X sensors on geyser 3/4 (`geyser4_info.xsensors`).
pub const LIVE_XSENSORS: usize = 20;
/// Live Y sensors on geyser 3/4 (`geyser4_info.ysensors`).
pub const LIVE_YSENSORS: usize = 10;
/// `geyser4_info.datalen` — the geyser 3/4 interrupt report size.
pub const DATALEN: usize = 64;
/// `geyser4_info.xfact` — X sensor spacing in the reported coordinate.
pub const XFACT: i32 = 64;
/// `geyser4_info.yfact` — Y sensor spacing in the reported coordinate.
pub const YFACT: i32 = 64;
/// `ATP_THRESHOLD` — sensor changes below this are ignored.
pub const THRESHOLD: i32 = 5;
/// `ATP_SCALE` — smoothing is done on pressure values shifted up by this.
pub const SCALE: u32 = 12;
/// `ATP_SMOOTHSIZE` — the padded smoothing array (max live + 8).
pub const SMOOTHSIZE: usize = 34;
/// Number of smoothing passes (`appletouch.c:396`).
const SMOOTH_PASSES: u32 = 4;
/// Zero pad on each side of the smoothing array (`appletouch.c:390-394`).
const SMOOTH_PAD: usize = 4;
/// `ATP_STATUS_BUTTON` (`appletouch.c:189`) — the trackpad's single button.
pub const BUTTON: u8 = 0x01;
/// `ATP_STATUS_BASE_UPDATE` (`appletouch.c:190`) — this report re-captures the
/// untouched-pad base and carries no motion.
pub const BASE_UPDATE: u8 = 0x04;
/// Screen-Y sign: the tracker's row index increases downward and the evdev
/// `ABS_Y` convention (which `atp_report_abs(ABS_Y)` follows) is positive
/// down, so a downward swipe yields `dy > 0`. One constant, flipped in one
/// place if the hardware gate says otherwise (packet 47 §3).
pub const Y_SIGN: i32 = 1;

/// One relative pointer step decoded from a geyser report. `dx`/`dy` are
/// screen-relative (positive right / positive down), like
/// [`crate::BootMouseReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeyserEvent {
    /// X displacement since the previous emitted position.
    pub dx: i16,
    /// Y displacement since the previous emitted position (screen-positive
    /// down, via [`Y_SIGN`]).
    pub dy: i16,
    /// `ATP_STATUS_BUTTON` of this report.
    pub left: bool,
}

/// Reorder raw report bytes into the 42-cell sensor array (26 X then 16 Y).
///
/// X: `k` in `0..10`, `xy[2k] = data[20+3k]`, `xy[2k+1] = data[21+3k]`.
/// Y: `k` in `0..5`, `xy[26+2k] = data[2+3k]`, `xy[27+2k] = data[3+3k]`.
///
/// The X and Y ranges never overlap (X ends at byte 48, Y at byte 15), and
/// the array-maxima cells (`xy[20..26]`, `xy[36..42]`) are left at zero —
/// Linux leaves them untouched too and `calculate_abs` never reads them.
pub fn reorder(data: &[u8; DATALEN]) -> [i8; SENSORS] {
    let mut xy = [0i8; SENSORS];
    for k in 0..LIVE_XSENSORS / 2 {
        // Linux `appletouch.c:674-678`: j = 19, use j+1/j+2, j += 3.
        xy[2 * k] = data[20 + 3 * k] as i8;
        xy[2 * k + 1] = data[21 + 3 * k] as i8;
    }
    for k in 0..LIVE_YSENSORS / 2 {
        // Linux `appletouch.c:679-683`: j = 1, use j+1/j+2, j += 3.
        xy[XSENSORS + 2 * k] = data[2 + 3 * k] as i8;
        xy[XSENSORS + 2 * k + 1] = data[3 + 3 * k] as i8;
    }
    xy
}

/// One report's change against the base: signed-8-bit round-robin wrap, then
/// the "prevent down drifting" clamp (`appletouch.c:696-710`). Negative
/// changes are a finger *leaving* a sensor, not pressure.
fn deltas(cur: &[i8; SENSORS], old: &[i8; SENSORS]) -> [i32; SENSORS] {
    let mut acc = [0i32; SENSORS];
    for i in 0..SENSORS {
        // Sign-extend both bytes before subtracting (they are `i8`s here).
        let mut change = i32::from(cur[i]) - i32::from(old[i]);
        // "This is a round-robin value, so couple with that" — the device
        // sends one signed byte, so a 255-byte jump is a 1-byte move.
        if change > 127 {
            change -= 256;
        }
        if change < -127 {
            change += 256;
        }
        // Prevent down drifting: a decreasing sensor is not pressure.
        acc[i] = if change < 0 { 0 } else { change };
    }
    acc
}

/// Clamp an i32 delta into the event's i16. Unreachable by construction (the
/// centroid is bounded by `(sensors-1)·fact`), but never a silent wrap.
fn clamp_i16(value: i32) -> i16 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

/// Stateful geyser 3/4 decoder: one per trackpad pipe.
///
/// The state is exactly `appletouch.c`'s `struct atp` minus what this port
/// deliberately omits (`idlecount`/`atp_reinit` — the polled pump tolerates
/// the always-streaming pad, packet 47 §0).
#[derive(Debug, Clone)]
pub struct Geyser {
    /// Untouched-pad base (`dev->xy_old`).
    xy_old: [i8; SENSORS],
    /// This report's pressure per sensor (`dev->xy_acc`).
    xy_acc: [i32; SENSORS],
    /// Padded smoothing scratch (`dev->smooth`, `dev->smooth_tmp`).
    smooth: [i32; SMOOTHSIZE],
    smooth_tmp: [i32; SMOOTHSIZE],
    /// Last reported/smoothed absolute position (`dev->x_old`, `y_old`);
    /// `-1` is Linux's "no seed yet" sentinel.
    x_old: i32,
    y_old: i32,
    /// Last reported finger count (`dev->fingers_old`).
    fingers_old: i32,
    /// Last *emitted* absolute position, for the relative deltas. `None`
    /// until the first emitted position (a new touch after a release).
    last_x: Option<i32>,
    last_y: Option<i32>,
    /// Last observed button bit, so a press/release with no motion still
    /// produces one event.
    last_button: bool,
}

impl Geyser {
    /// A decoder that has seen no reports: zero base, no position, button up
    /// (Linux's `kzalloc`'d `struct atp`).
    pub const fn new() -> Self {
        Self {
            xy_old: [0i8; SENSORS],
            xy_acc: [0i32; SENSORS],
            smooth: [0i32; SMOOTHSIZE],
            smooth_tmp: [0i32; SMOOTHSIZE],
            x_old: -1,
            y_old: -1,
            fingers_old: 0,
            last_x: None,
            last_y: None,
            last_button: false,
        }
    }

    /// Feed one interrupt-IN report. A length other than [`DATALEN`] is
    /// refused (short = truncation, long = not a geyser report) and the state
    /// is left untouched — the caller validates by role before calling.
    pub fn report(&mut self, data: &[u8]) -> Result<Option<GeyserEvent>, Error> {
        let Ok(frame) = <&[u8; DATALEN]>::try_from(data) else {
            return Err(if data.len() < DATALEN {
                Error::Truncated
            } else {
                Error::Malformed
            });
        };
        Ok(self.step(frame))
    }

    /// The last emitted absolute position `(x, y)`, for tests and diagnostics.
    pub fn position(&self) -> Option<(i32, i32)> {
        match (self.last_x, self.last_y) {
            (Some(x), Some(y)) => Some((x, y)),
            _ => None,
        }
    }

    /// One report through the ported pipeline. `data` is exactly 64 bytes.
    fn step(&mut self, data: &[u8; DATALEN]) -> Option<GeyserEvent> {
        let cur = reorder(data);
        let status = data[DATALEN - 1];

        // 1. A base-update report only re-captures the untouched-pad base
        //    (`appletouch.c:687-694`); geyser 3/4 has no `valid` first-sample
        //    guard, so this is also what seeds a fresh decoder.
        if status & BASE_UPDATE != 0 {
            self.xy_old = cur;
            return None;
        }

        // 2. Difference against the *base* (assign, never accumulate); the
        //    base is only re-captured by a BASE_UPDATE report above. Linux's
        //    geyser 3/4 callback does not copy `xy_cur` into `xy_old` here —
        //    that is why pressure persists while the finger rests.
        self.xy_acc = deltas(&cur, &self.xy_old);

        // 3. Per-axis centroid and hump count. Linux's own call shape: the
        //    array maxima (26/16), not the live counts — identical because the
        //    maxima cells are always zero (see `reorder`), pinned by a test.
        let (mut x, x_fingers) = self.calculate_abs(0, XSENSORS, XFACT);
        let (mut y, y_fingers) = self.calculate_abs(XSENSORS, YSENSORS, YFACT);
        let fingers = x_fingers.max(y_fingers);

        // 4. Finger gate and 7/8 EMA (`appletouch.c:723-743`).
        let mut emitted = None;
        if x != 0 && y != 0 && fingers == self.fingers_old {
            if self.x_old != -1 {
                x = (self.x_old * 7 + x) >> 3;
                y = (self.y_old * 7 + y) >> 3;
                self.x_old = x;
                self.y_old = y;
                emitted = Some((x, y));
            }
            self.x_old = x;
            self.y_old = y;
        } else if x == 0 && y == 0 {
            // Release: no touch. Reset the seed and the accumulator.
            self.x_old = -1;
            self.y_old = -1;
            self.fingers_old = 0;
            self.xy_acc = [0; SENSORS];
            self.last_x = None;
            self.last_y = None;
        }
        // A change in the finger count re-seeds the EMA *and* forgets the last
        // position: the centroid of a different finger count is not a move, so
        // the next emitted position must seed again, not be diffed (#89).
        if fingers != self.fingers_old {
            self.x_old = -1;
            self.y_old = -1;
            self.last_x = None;
            self.last_y = None;
        }
        self.fingers_old = fingers;

        // 5. Relative deltas and the button bit (this crate's own layer: the
        //    kernel sink is a relative queue, Linux's is an absolute axis).
        let left = status & BUTTON != 0;
        let mut event = None;
        if let Some((px, py)) = emitted {
            if let (Some(last_x), Some(last_y)) = (self.last_x, self.last_y) {
                let dx = px - last_x;
                let dy = Y_SIGN * (py - last_y);
                if dx != 0 || dy != 0 {
                    event = Some(GeyserEvent {
                        dx: clamp_i16(dx),
                        dy: clamp_i16(dy),
                        left,
                    });
                }
            }
            self.last_x = Some(px);
            self.last_y = Some(py);
        }
        if left != self.last_button {
            self.last_button = left;
            // A click on a still finger (or on an untouched pad) is motion
            // `(0, 0)` plus the new button state, never a dropped press.
            event = Some(event.unwrap_or(GeyserEvent { dx: 0, dy: 0, left }));
        }
        event
    }

    /// `atp_calculate_abs` (`appletouch.c:332-429`): hump-count the pressure
    /// of one axis, smooth it, and return `(centroid, fingers)`. `(0, 0)` when
    /// no finger is present or no pressure survives smoothing.
    fn calculate_abs(&mut self, offset: usize, count: usize, fact: i32) -> (i32, i32) {
        // `count <= XSENSORS` by construction (26 for X, 16 for Y).
        let mut sensors = [0i32; XSENSORS];
        sensors[..count].copy_from_slice(&self.xy_acc[offset..offset + count]);

        // Hump counting: transitions from non-increasing to increasing.
        let mut fingers = 0i32;
        let mut is_increasing = false;
        for i in 0..count {
            if sensors[i] < THRESHOLD {
                if is_increasing {
                    is_increasing = false;
                }
            } else if i < 1 || (!is_increasing && sensors[i - 1] < sensors[i]) {
                fingers += 1;
                is_increasing = true;
            } else if i > 0 && sensors[i - 1] - sensors[i] > THRESHOLD {
                is_increasing = false;
            }
        }
        if fingers < 1 {
            return (0, 0);
        }

        // Pull the values up by ATP_SCALE into a 4-zero-padded array.
        self.smooth = [0; SMOOTHSIZE];
        for (i, &value) in sensors.iter().enumerate().take(count) {
            self.smooth[i + SMOOTH_PAD] = value << SCALE;
        }
        // Four passes of (prev + 2·current + next)/4, with the two edges
        // averaged pairwise (`appletouch.c:396-410`).
        for _ in 0..SMOOTH_PASSES {
            self.smooth_tmp[0] = (self.smooth[0] + self.smooth[1]) / 2;
            for i in 1..count + 7 {
                self.smooth_tmp[i] =
                    (self.smooth[i - 1] + self.smooth[i] * 2 + self.smooth[i + 1]) / 4;
            }
            self.smooth_tmp[count + 7] = (self.smooth[count + 6] + self.smooth[count + 7]) / 2;
            self.smooth = self.smooth_tmp;
        }

        // Centroid, skipping values that truncate to zero at this scale.
        // i64, not i32: `pcum * fact` overflows a 32-bit accumulator at
        // maximum pressure (~1.2e10) — the C form wraps silently.
        let mut pcum: i64 = 0;
        let mut psum: i64 = 0;
        for (i, &value) in self.smooth.iter().enumerate().take(count + 8) {
            if (value >> SCALE) > 0 {
                pcum += i64::from(value) * i as i64;
                psum += i64::from(value);
            }
        }
        if psum <= 0 {
            return (0, 0);
        }
        let position = (pcum * i64::from(fact) / psum) as i32;
        (position, fingers)
    }
}

impl Default for Geyser {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- the capture's first eight completed 32-byte prefixes ---------------
    //
    // `tpcap2.bin`, usbmon lines `C Ii:2:002:1 ... 64 = <8 words>`; the first
    // 32 of each 64-byte report. The tail was never captured: fixtures
    // zero-extend it, and no assertion below depends on a tail byte.

    const PREFIXES: [[u8; 32]; 8] = [
        [
            0x05, 0x77, 0x63, 0x65, 0x77, 0x6d, 0x6d, 0x77, 0xe8, 0xdc, 0x77, 0xd1, 0xeb, 0x77,
            0xf4, 0xe1, 0x00, 0x00, 0x00, 0x88, 0x26, 0x27, 0x88, 0x1c, 0x0e, 0x87, 0x06, 0xfa,
            0x77, 0xf1, 0xe3, 0x77,
        ],
        [
            0x05, 0x77, 0x63, 0x66, 0x77, 0x74, 0x85, 0x77, 0xe9, 0xdc, 0x77, 0xd1, 0xeb, 0x77,
            0xf4, 0xe2, 0x00, 0x00, 0x00, 0x88, 0x26, 0x27, 0x88, 0x1c, 0x0e, 0x87, 0x07, 0xfa,
            0x77, 0xf1, 0xe3, 0x77,
        ],
        [
            0x05, 0x77, 0x64, 0x65, 0x77, 0x76, 0x85, 0x77, 0xe9, 0xdd, 0x77, 0xd1, 0xeb, 0x77,
            0xf4, 0xe2, 0x00, 0x00, 0x00, 0x88, 0x26, 0x27, 0x88, 0x1d, 0x0e, 0x87, 0x07, 0xfa,
            0x77, 0xf1, 0xe3, 0x77,
        ],
        [
            0x05, 0x77, 0x63, 0x66, 0x77, 0x78, 0x83, 0x77, 0xe9, 0xdd, 0x77, 0xd2, 0xeb, 0x77,
            0xf4, 0xe1, 0x00, 0x00, 0x00, 0x88, 0x26, 0x27, 0x88, 0x1d, 0x0e, 0x87, 0x07, 0xfa,
            0x77, 0xf1, 0xe3, 0x77,
        ],
        [
            0x05, 0x77, 0x64, 0x66, 0x77, 0x7b, 0x83, 0x77, 0xe9, 0xdd, 0x77, 0xd1, 0xeb, 0x77,
            0xf5, 0xe2, 0x00, 0x00, 0x00, 0x88, 0x27, 0x27, 0x88, 0x1c, 0x0e, 0x87, 0x07, 0xfa,
            0x77, 0xf1, 0xe3, 0x77,
        ],
        [
            0x05, 0x77, 0x63, 0x66, 0x77, 0x7d, 0x83, 0x77, 0xe9, 0xdc, 0x77, 0xd1, 0xeb, 0x77,
            0xf5, 0xe2, 0x00, 0x00, 0x00, 0x88, 0x26, 0x27, 0x88, 0x1c, 0x0e, 0x87, 0x06, 0xfa,
            0x77, 0xf1, 0xe3, 0x77,
        ],
        [
            0x05, 0x77, 0x64, 0x66, 0x77, 0x7e, 0x82, 0x77, 0xe9, 0xdd, 0x77, 0xd1, 0xeb, 0x77,
            0xf5, 0xe2, 0x00, 0x00, 0x00, 0x88, 0x26, 0x27, 0x88, 0x1c, 0x0e, 0x87, 0x07, 0xfa,
            0x77, 0xf2, 0xe3, 0x77,
        ],
        [
            0x05, 0x77, 0x63, 0x66, 0x77, 0x7f, 0x81, 0x77, 0xe9, 0xdd, 0x77, 0xd2, 0xeb, 0x77,
            0xf5, 0xe2, 0x00, 0x00, 0x00, 0x88, 0x26, 0x27, 0x88, 0x1c, 0x0e, 0x87, 0x07, 0xfa,
            0x77, 0xf1, 0xe3, 0x77,
        ],
    ];

    /// The ten Y cells, decoded by hand from each prefix's bytes
    /// {2,3,5,6,8,9,11,12,14,15} (signed bytes).
    const EXPECTED_Y: [[i8; LIVE_YSENSORS]; 8] = [
        [99, 101, 109, 109, -24, -36, -47, -21, -12, -31],
        [99, 102, 116, -123, -23, -36, -47, -21, -12, -30],
        [100, 101, 118, -123, -23, -35, -47, -21, -12, -30],
        [99, 102, 120, -125, -23, -35, -46, -21, -12, -31],
        [100, 102, 123, -125, -23, -35, -47, -21, -11, -30],
        [99, 102, 125, -125, -23, -36, -47, -21, -11, -30],
        [100, 102, 126, -126, -23, -35, -47, -21, -11, -30],
        [99, 102, 127, -127, -23, -35, -46, -21, -11, -30],
    ];

    /// The eight X cells derivable from a prefix (bytes
    /// {20,21,23,24,26,27,29,30}); the remaining six pairs need bytes 32..48,
    /// which the capture does not contain.
    const EXPECTED_X: [[i8; 8]; 8] = [
        [38, 39, 28, 14, 6, -6, -15, -29],
        [38, 39, 28, 14, 7, -6, -15, -29],
        [38, 39, 29, 14, 7, -6, -15, -29],
        [38, 39, 29, 14, 7, -6, -15, -29],
        [39, 39, 28, 14, 7, -6, -15, -29],
        [38, 39, 28, 14, 6, -6, -15, -29],
        [38, 39, 28, 14, 7, -6, -14, -29],
        [38, 39, 28, 14, 7, -6, -15, -29],
    ];

    /// Zero-extend a captured prefix to a full report.
    fn frame(prefix: &[u8; 32]) -> [u8; DATALEN] {
        let mut data = [0u8; DATALEN];
        data[..32].copy_from_slice(prefix);
        data
    }

    /// A report whose live sensors all carry `value` except the ranges given.
    fn synthetic(x: &[(usize, i8)], y: &[(usize, i8)], status: u8) -> [u8; DATALEN] {
        let mut data = [0u8; DATALEN];
        data[0] = 0x05; // report ID 5 (geyser raw mode)
        for &(cell, value) in y {
            // Cell c is pair k = c/2 at byte 2+3k (+1 for the odd cell).
            let k = cell / 2;
            data[2 + 3 * k + cell % 2] = value as u8;
        }
        for &(cell, value) in x {
            let k = cell / 2;
            data[20 + 3 * k + cell % 2] = value as u8;
        }
        data[DATALEN - 1] = status;
        data
    }

    /// A stable single hump on the Y axis (rows 4 and 5) so the gate's
    /// `y != 0` and the finger count stay fixed across a synthetic sweep.
    const Y_HUMP: [(usize, i8); 3] = [(3, 20), (4, 60), (5, 20)];

    // --- increment 1: the reorder and the captured vectors ------------------

    #[test]
    fn reorder_matches_the_eight_captured_prefixes() {
        for (n, prefix) in PREFIXES.iter().enumerate() {
            let xy = reorder(&frame(prefix));
            assert_eq!(
                &xy[XSENSORS..XSENSORS + LIVE_YSENSORS],
                &EXPECTED_Y[n],
                "prefix {n}: the ten Y cells (bytes 2..15) must match the capture"
            );
            assert_eq!(
                &xy[..8],
                &EXPECTED_X[n],
                "prefix {n}: the eight prefix-derived X cells (bytes 20..31) must match"
            );
            // The six X pairs that need bytes 32..48 are *not* in the capture:
            // the zero-extended tail decodes to zero and must never be read as
            // real sensor pressure. Same for the array-maxima cells.
            assert_eq!(&xy[8..LIVE_XSENSORS], &[0i8; 12], "prefix {n}: X tail");
            assert_eq!(
                &xy[LIVE_XSENSORS..XSENSORS],
                &[0i8; 6],
                "prefix {n}: X maxima"
            );
            assert_eq!(
                &xy[XSENSORS + LIVE_YSENSORS..],
                &[0i8; 6],
                "prefix {n}: Y maxima"
            );
        }
    }

    #[test]
    fn x_and_y_ranges_do_not_overlap_and_the_gap_bytes_are_ignored() {
        let mut data = [0u8; DATALEN];
        // Every gap/separator byte gets a distinctive value; only 20..48
        // (X pairs) and 2..15 (Y pairs) may influence the array.
        for (i, byte) in data.iter_mut().enumerate() {
            *byte = 0x40 | (i as u8 & 0x3f);
        }
        let xy = reorder(&data);
        // Byte 22 is a separator inside the X area: it must not reach xy[?].
        assert_eq!(xy[0], data[20] as i8);
        assert_eq!(xy[1], data[21] as i8);
        assert_eq!(xy[2], data[23] as i8); // byte 22 skipped
        assert_eq!(xy[3], data[24] as i8);
        assert_eq!(xy[XSENSORS], data[2] as i8);
        assert_eq!(xy[XSENSORS + 1], data[3] as i8);
        assert_eq!(xy[XSENSORS + 2], data[5] as i8); // byte 4 skipped
        // Last live cells: X pair 9 = bytes 47/48, Y pair 4 = bytes 14/15.
        assert_eq!(xy[18], data[47] as i8);
        assert_eq!(xy[19], data[48] as i8);
        assert_eq!(xy[XSENSORS + 8], data[14] as i8);
        assert_eq!(xy[XSENSORS + 9], data[15] as i8);
    }

    // --- increment 1: the difference step, wrap and clamp -------------------

    #[test]
    fn the_diff_wraps_the_round_robin_byte_and_never_drifts_down() {
        let old = [0i8; SENSORS];
        let mut cur = [0i8; SENSORS];
        // 127 - (-128) = 255 > 127 → reads as -1 → clamped to 0.
        cur[0] = 127;
        let prev = [-128i8; SENSORS];
        assert_eq!(deltas(&cur, &prev)[0], 0);
        // -128 - 127 = -255 < -127 → +256 = 1.
        cur[0] = -128;
        let prev = [127i8; SENSORS];
        assert_eq!(deltas(&cur, &prev)[0], 1);
        // A plain increase is the difference; a decrease is 0.
        cur[0] = 100;
        assert_eq!(deltas(&cur, &old)[0], 100);
        cur[0] = -5;
        let prev = [10i8; SENSORS];
        assert_eq!(deltas(&cur, &prev)[0], 0);
        // The clamp keeps the maximum legal change (127).
        cur[0] = 127;
        assert_eq!(deltas(&cur, &old)[0], 127);
        // Only cell 0 was touched: the rest of the array stays zero.
        let all = deltas(&cur, &old);
        assert!(all[1..].iter().all(|&d| d == 0));
    }

    // --- increment 1: the full pipeline -------------------------------------

    #[test]
    fn a_base_update_seeds_the_base_and_emits_nothing() {
        let mut geyser = Geyser::new();
        let seed = synthetic(&[], &[], BASE_UPDATE);
        assert_eq!(geyser.report(&seed), Ok(None));
        // A base update with a hump already on the pad still emits nothing:
        // the report is the untouched-pad snapshot, which is exactly what a
        // rebind sends.
        let hump = synthetic(&[(5, 100)], &Y_HUMP, BASE_UPDATE);
        assert_eq!(geyser.report(&hump), Ok(None));
        assert_eq!(geyser.position(), None);
    }

    #[test]
    fn a_monotone_swipe_yields_monotone_positions_and_telescoping_deltas() {
        let mut geyser = Geyser::new();
        // Seed the untouched pad (all sensors at zero), then walk a single
        // pressure hump rightwards; the Y hump stays put so the gate's
        // `y != 0` holds and the finger count never changes.
        assert_eq!(geyser.report(&synthetic(&[], &[], BASE_UPDATE)), Ok(None));
        let mut deltas = std::vec::Vec::new();
        let mut first = None;
        for step in 0..18usize {
            let column = 4 + step.min(8); // columns 4..12, then hold
            let report = synthetic(
                &[(column - 1, 40), (column, 100), (column + 1, 40)],
                &Y_HUMP,
                0,
            );
            let event = geyser.report(&report).expect("64-byte report");
            // `position()` becomes Some on the seed report (no delta yet).
            if first.is_none() {
                first = geyser.position();
            }
            if let Some(event) = event {
                assert!(
                    event.dx >= 0,
                    "a rightward swipe must never step left (got {})",
                    event.dx
                );
                assert_eq!(event.dy, 0, "a pure X sweep must not move Y");
                deltas.push(event.dx);
            }
        }
        let last = geyser.position().expect("the sweep emitted positions");
        let first = first.expect("the sweep emitted positions");
        let sum: i32 = deltas.iter().map(|&d| i32::from(d)).sum();
        assert_eq!(
            sum,
            last.0 - first.0,
            "the relative deltas must telescope to the net displacement"
        );
        assert!(sum > 0, "the sweep must move the pointer right");
        assert!(
            deltas.iter().any(|&d| d > 0),
            "at least one report must carry motion"
        );
    }

    #[test]
    fn a_release_resets_the_position_so_the_next_touch_seeds_again() {
        let mut geyser = Geyser::new();
        assert_eq!(geyser.report(&synthetic(&[], &[], BASE_UPDATE)), Ok(None));
        for step in 0..6usize {
            let column = 4 + step;
            let report = synthetic(
                &[(column - 1, 40), (column, 100), (column + 1, 40)],
                &Y_HUMP,
                0,
            );
            let _ = geyser.report(&report).expect("64-byte report");
        }
        assert!(geyser.position().is_some());
        // No pressure anywhere: the gate resets the seed and the accumulator.
        let release = synthetic(&[], &[], 0);
        assert_eq!(geyser.report(&release), Ok(None));
        assert_eq!(geyser.position(), None);
        // A new touch at the same place must seed, not jump from the old one.
        for step in 0..4usize {
            let column = 6 + step;
            let report = synthetic(
                &[(column - 1, 40), (column, 100), (column + 1, 40)],
                &Y_HUMP,
                0,
            );
            let _ = geyser.report(&report).expect("64-byte report");
        }
        let (x, _) = geyser.position().expect("re-seeded");
        assert!(
            (4..=13).contains(&(x / XFACT)),
            "a re-seed starts near the new touch, got x = {x}"
        );
    }

    /// Issue #89: a still finger whose count flickers (a second hump appears
    /// for a few reports) must not move the pointer when the count returns.
    /// The re-seed after a count change must not compare against the
    /// position the flicker left behind.
    #[test]
    fn a_still_finger_whose_count_flickers_does_not_jump_on_return() {
        let mut geyser = Geyser::new();
        assert_eq!(geyser.report(&synthetic(&[], &[], BASE_UPDATE)), Ok(None));
        let single = |_: usize| synthetic(&[(5, 40), (6, 100), (7, 40)], &Y_HUMP, 0);
        // A second hump on the Y axis (cell 0, before Y_HUMP at 3..5).
        let flicker = synthetic(
            &[(5, 40), (6, 100), (7, 40)],
            &[(0, 100), (3, 20), (4, 60), (5, 20)],
            0,
        );
        for _ in 0..8 {
            let _ = geyser.report(&single(0)).expect("64-byte report");
        }
        for _ in 0..3 {
            let _ = geyser.report(&flicker).expect("64-byte report");
        }
        assert_eq!(
            geyser.fingers_old, 2,
            "the second hump must count as a finger"
        );
        for _ in 0..8 {
            let event = geyser.report(&single(0)).expect("64-byte report");
            if let Some(event) = event {
                assert_eq!(
                    (event.dx, event.dy),
                    (0, 0),
                    "a still finger must not move the pointer after its count flickers"
                );
            }
        }
    }

    #[test]
    fn the_button_bit_is_bit_0_of_the_last_byte() {
        let mut geyser = Geyser::new();
        assert_eq!(geyser.report(&synthetic(&[], &[], BASE_UPDATE)), Ok(None));
        // Prime the position with two still reports (X and Y both nonzero).
        for _ in 0..3 {
            let _ = geyser.report(&synthetic(&[(5, 60)], &Y_HUMP, 0));
        }
        // Press with no motion: one button-only event.
        let press = synthetic(&[(5, 60)], &Y_HUMP, BUTTON);
        let event = geyser.report(&press).expect("64-byte report");
        assert_eq!(
            event,
            Some(GeyserEvent {
                dx: 0,
                dy: 0,
                left: true
            })
        );
        // Repeating the pressed state emits nothing (no motion, no change).
        assert_eq!(geyser.report(&press), Ok(None));
        // Release.
        let release = synthetic(&[(5, 60)], &Y_HUMP, 0);
        let event = geyser.report(&release).expect("64-byte report");
        assert_eq!(
            event,
            Some(GeyserEvent {
                dx: 0,
                dy: 0,
                left: false
            })
        );
        // Bit 2 (BASE_UPDATE) and bit 1 are not the button.
        let other_bits = synthetic(&[(5, 60)], &Y_HUMP, 0x02);
        assert_eq!(geyser.report(&other_bits), Ok(None));
    }

    #[test]
    fn a_wrong_length_is_refused_and_leaves_the_state_alone() {
        let mut geyser = Geyser::new();
        assert_eq!(geyser.report(&[0u8; 63]), Err(Error::Truncated));
        assert_eq!(geyser.report(&[0u8; 65]), Err(Error::Malformed));
        assert_eq!(geyser.report(&[]), Err(Error::Truncated));
        // A refused report must not have seeded anything.
        assert_eq!(geyser.position(), None);
        assert_eq!(geyser.report(&[0u8; DATALEN]), Ok(None));
    }

    #[test]
    fn max_pressure_matches_an_independent_i128_centroid() {
        // All live X sensors at the maximum legal change (127), evaluated with
        // Linux's own call shape `(0, ATP_XSENSORS)` = 26 cells. The C
        // `pcum * fact` step overflows a 32-bit int here; the port's i64 must
        // return the arithmetic quotient, and the wrapped 32-bit form must
        // visibly differ (the documented deviation).
        let mut geyser = Geyser::new();
        geyser.xy_acc[..LIVE_XSENSORS].fill(127);
        let (position, fingers) = geyser.calculate_abs(0, XSENSORS, XFACT);
        assert_eq!(fingers, 1);

        let mut smooth = [0i128; SMOOTHSIZE];
        for slot in smooth.iter_mut().skip(SMOOTH_PAD).take(LIVE_XSENSORS) {
            *slot = 127i128 << SCALE;
        }
        for _ in 0..SMOOTH_PASSES {
            let mut tmp = [0i128; SMOOTHSIZE];
            tmp[0] = (smooth[0] + smooth[1]) / 2;
            for i in 1..XSENSORS + 7 {
                tmp[i] = (smooth[i - 1] + smooth[i] * 2 + smooth[i + 1]) / 4;
            }
            tmp[XSENSORS + 7] = (smooth[XSENSORS + 6] + smooth[XSENSORS + 7]) / 2;
            smooth = tmp;
        }
        let mut reference_pcum = 0i128;
        let mut reference_psum = 0i128;
        for (i, &value) in smooth.iter().enumerate().take(XSENSORS + 8) {
            if (value >> SCALE) > 0 {
                reference_pcum += value * i as i128;
                reference_psum += value;
            }
        }
        let expected = (reference_pcum * i128::from(XFACT) / reference_psum) as i32;
        assert_eq!(position, expected);
        assert!(position > 0);

        let pcum32 = reference_pcum as i32;
        let psum32 = reference_psum as i32;
        let wrapped = pcum32.wrapping_mul(XFACT) / psum32;
        assert_ne!(
            wrapped, expected,
            "the 32-bit C form must actually overflow here, or this test proves nothing"
        );
    }

    #[test]
    fn linuxs_26_16_counts_equal_the_live_20_10_counts() {
        // Linux calls `atp_calculate_abs` with the array maxima (offset 0/26,
        // counts 26/16, `appletouch.c:714-717`), and this port matches it.
        // The reorder never writes the maxima cells, so the two forms must be
        // numerically identical on every real vector — this is what makes the
        // live counts a safe mental model, stated instead of assumed.
        for (n, prefix) in PREFIXES.iter().enumerate() {
            let cur = reorder(&frame(prefix));
            let acc = deltas(&cur, &[0i8; SENSORS]);
            let mut geyser = Geyser::new();
            geyser.xy_acc = acc;
            assert_eq!(
                geyser.calculate_abs(0, LIVE_XSENSORS, XFACT),
                geyser.calculate_abs(0, XSENSORS, XFACT),
                "prefix {n}: the X live-count and array-maxima calls must agree"
            );
            assert_eq!(
                geyser.calculate_abs(XSENSORS, LIVE_YSENSORS, YFACT),
                geyser.calculate_abs(XSENSORS, YSENSORS, YFACT),
                "prefix {n}: the Y live-count and array-maxima calls must agree"
            );
        }
        // A hump on the last live pair of each axis (the boundary where a
        // missing read could differ), plus a max-pressure cell.
        let mut acc = [0i32; SENSORS];
        acc[18] = 40;
        acc[19] = 100;
        acc[XSENSORS + 8] = 40;
        acc[XSENSORS + 9] = 90;
        let mut geyser = Geyser::new();
        geyser.xy_acc = acc;
        assert_eq!(
            geyser.calculate_abs(0, LIVE_XSENSORS, XFACT),
            geyser.calculate_abs(0, XSENSORS, XFACT)
        );
        assert_eq!(
            geyser.calculate_abs(XSENSORS, LIVE_YSENSORS, YFACT),
            geyser.calculate_abs(XSENSORS, YSENSORS, YFACT)
        );
    }

    #[test]
    fn y_sign_is_the_one_constant_that_maps_rows_to_screen_motion() {
        // The same sweep downward on Y (increasing rows) must move dy in the
        // direction Y_SIGN names. The assertion holds for either value of the
        // constant — it proves the constant is applied, not which way the
        // hardware gate will settle it.
        let mut geyser = Geyser::new();
        assert_eq!(geyser.report(&synthetic(&[], &[], BASE_UPDATE)), Ok(None));
        let mut saw_motion = false;
        for step in 0..10usize {
            let row = 2 + step.min(4);
            let report = synthetic(&[(6, 100)], &[(row, 20), (row + 1, 60), (row + 2, 20)], 0);
            if let Ok(Some(event)) = geyser.report(&report)
                && event.dy != 0
            {
                saw_motion = true;
                assert_eq!(
                    event.dy > 0,
                    Y_SIGN > 0,
                    "a downward sweep must map through Y_SIGN (got dy {})",
                    event.dy
                );
            }
        }
        assert!(saw_motion, "the sweep must emit a Y position change");
    }
}
