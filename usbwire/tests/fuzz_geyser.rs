//! Deterministic, seeded fuzz-style host tests for the geyser 3/4 report
//! decoder (`usbwire::geyser`, D-57: every parser gets its fuzz target).
//!
//! No external fuzz dependency: a xorshift64* PRNG drives fixed numbers of
//! 64-byte reports through the same pipeline the kernel runs, plus the
//! all-zero / all-`0xFF` / BASE_UPDATE-storm classes the device can actually
//! send. The assertions are the ones the decoder promises externally:
//!
//! - **never panics** on any report (a panic is a ring-0 DoS from one
//!   hostile USB packet),
//! - the reported position stays inside the centroid's arithmetic bound
//!   (`(count + 7) · fact`: 33·64 for X, 23·64 for Y),
//! - the relative event is exactly the clamp of the position difference
//!   against the previous emitted position, with `Y_SIGN` applied to Y,
//! - a button transition always emits, and a BASE_UPDATE report never does.
//!
//! The finger count is internal to `calculate_abs` (it never leaves the
//! decoder); its observable consequences are covered by the position and
//! event bounds above rather than by reaching into private state.

use usbwire::geyser::{
    BASE_UPDATE, BUTTON, DATALEN, Geyser, LIVE_XSENSORS, LIVE_YSENSORS, SENSORS, XFACT, XSENSORS,
    Y_SIGN, YFACT, YSENSORS, reorder,
};

// ---------------------------------------------------------------------------
// The deterministic PRNG and the panic-capturing runner
// ---------------------------------------------------------------------------

/// xorshift64* — deterministic and reproducible from one `u64` seed.
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }

    fn below(&mut self, n: usize) -> usize {
        debug_assert!(n > 0);
        (self.next_u64() % n as u64) as usize
    }

    fn fill(&mut self, buf: &mut [u8]) {
        for b in buf {
            *b = self.byte();
        }
    }
}

/// Run one decoder call under `catch_unwind`; a panic is re-raised with the
/// seed, the iteration and the exact report so the failure reproduces.
fn catch<T>(seed: u64, iteration: usize, input: &[u8], f: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| String::from("<non-string panic payload>"));
            panic!(
                "geyser decoder panicked: seed={seed:#018x} iteration={iteration} input={} panic={message}",
                hex(input)
            );
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&std::format!("{b:02x}"));
    }
    out
}

// ---------------------------------------------------------------------------
// Bounds and synthetic reports
// ---------------------------------------------------------------------------

/// Largest centroid index the smoothing/centroid loop can read: for an axis
/// of `count` sensors the loop takes `count + 8` slots, so the highest index
/// is `count + 7`; the position is `index · fact` at most.
const X_MAX: i32 = (XSENSORS as i32 + 7) * XFACT;
const Y_MAX: i32 = (YSENSORS as i32 + 7) * YFACT;

/// Write one live sensor cell (X: 0..20, Y: 0..10) with a signed value.
fn place(data: &mut [u8; DATALEN], x: bool, cell: usize, value: i8) {
    let pair = cell / 2;
    let offset = if x {
        20 + 3 * pair + cell % 2
    } else {
        2 + 3 * pair + cell % 2
    };
    data[offset] = value as u8;
}

/// A report carrying a random pressure hump on each axis (the path that
/// actually reaches smoothing and the centroid), with a random status byte.
fn hump_report(rng: &mut Rng) -> [u8; DATALEN] {
    let mut data = [0u8; DATALEN];
    data[0] = 0x05; // geyser raw report id, as in the captured reports
    let x = rng.below(LIVE_XSENSORS - 1);
    place(&mut data, true, x, 40);
    place(&mut data, true, x + 1, 100);
    let y = rng.below(LIVE_YSENSORS - 1);
    place(&mut data, false, y, 40);
    place(&mut data, false, y + 1, 100);
    data[DATALEN - 1] = match rng.below(4) {
        0 => 0,
        1 => BUTTON,
        2 => BASE_UPDATE,
        _ => BUTTON | BASE_UPDATE,
    };
    data
}

// ---------------------------------------------------------------------------
// reorder: the fixed byte mapping
// ---------------------------------------------------------------------------

#[test]
fn fuzz_reorder_never_panics_and_only_reads_the_documented_bytes() {
    const SEED: u64 = 0x5EED_0101_0000_0101;
    let mut rng = Rng::new(SEED);
    for iteration in 0..10_000 {
        let mut data = [0u8; DATALEN];
        rng.fill(&mut data);
        catch(SEED, iteration, &data, || {
            let xy = reorder(&data);
            // X pairs: xy[2k] = data[20+3k], xy[2k+1] = data[21+3k].
            for k in 0..LIVE_XSENSORS / 2 {
                assert_eq!(xy[2 * k], data[20 + 3 * k] as i8);
                assert_eq!(xy[2 * k + 1], data[21 + 3 * k] as i8);
            }
            // Y pairs: xy[26+2k] = data[2+3k], xy[27+2k] = data[3+3k].
            for k in 0..LIVE_YSENSORS / 2 {
                assert_eq!(xy[XSENSORS + 2 * k], data[2 + 3 * k] as i8);
                assert_eq!(xy[XSENSORS + 2 * k + 1], data[3 + 3 * k] as i8);
            }
            // The array-maxima cells are never written.
            assert_eq!(&xy[LIVE_XSENSORS..XSENSORS], &[0i8; 6]);
            assert_eq!(&xy[XSENSORS + LIVE_YSENSORS..], &[0i8; 6]);
            assert_eq!(xy.len(), SENSORS);
        });
    }
}

// ---------------------------------------------------------------------------
// Geyser::report: hostile report classes through the whole pipeline
// ---------------------------------------------------------------------------

#[test]
fn fuzz_report_never_panics_and_stays_bounded() {
    const SEED: u64 = 0x5EED_0102_0000_0102;
    let mut rng = Rng::new(SEED);
    let mut geyser = Geyser::new();
    // The button bit the decoder last saw on a *pipeline* report. A
    // BASE_UPDATE report returns before the button logic, so it never
    // updates that state.
    let mut last_left = false;
    for iteration in 0..20_000 {
        let mut data = [0u8; DATALEN];
        match iteration % 5 {
            0 => data = [0xFF; DATALEN], // all-ones (BASE_UPDATE set)
            1 => data = [0x00; DATALEN], // all-zero (release)
            2 => rng.fill(&mut data),    // pure noise
            3 => {
                // BASE_UPDATE storm: random payload, status forced.
                rng.fill(&mut data);
                data[DATALEN - 1] |= BASE_UPDATE;
            }
            _ => data = hump_report(&mut rng),
        }
        let base_update = data[DATALEN - 1] & BASE_UPDATE != 0;
        let left = data[DATALEN - 1] & BUTTON != 0;
        let before = geyser.position();
        let event = catch(SEED, iteration, &data, || {
            geyser.report(&data).expect("64-byte report")
        });
        let after = geyser.position();

        if let Some(event) = event {
            assert_eq!(event.left, left, "the event carries the report's button");
            assert!(event.dx.unsigned_abs() as i32 <= X_MAX);
            assert!(event.dy.unsigned_abs() as i32 <= Y_MAX);
        }
        if let Some((x, y)) = after {
            assert!((0..=X_MAX).contains(&x), "X centroid {x} out of bound");
            assert!((0..=Y_MAX).contains(&y), "Y centroid {y} out of bound");
        }

        if base_update {
            assert!(event.is_none(), "BASE_UPDATE must emit nothing");
            continue;
        }
        if left != last_left {
            assert!(event.is_some(), "a button transition must emit");
            last_left = left;
        }
        match (before, after) {
            (Some((px, py)), Some((x, y))) if (x, y) != (px, py) => {
                // A moved position always emits, with the telescoping delta
                // (the bounds above make the i16 clamp a no-op here).
                let event = event.expect("a moved position must emit");
                assert_eq!(i32::from(event.dx), x - px);
                assert_eq!(i32::from(event.dy), Y_SIGN * (y - py));
            }
            (None, Some(_)) => {
                // The first emitted position only seeds: no motion delta.
                if let Some(event) = event {
                    assert_eq!((event.dx, event.dy), (0, 0));
                }
            }
            _ => {}
        }
    }
}

#[test]
fn fuzz_base_update_storms_never_panic_and_never_move() {
    const SEED: u64 = 0x5EED_0103_0000_0103;
    let mut rng = Rng::new(SEED);
    let mut geyser = Geyser::new();
    // Seed a position first, so a storm that wrongly emitted would change it.
    let seed = hump_report(&mut rng);
    let mut first = true;
    for iteration in 0..10_000 {
        let mut data = [0u8; DATALEN];
        rng.fill(&mut data);
        data[DATALEN - 1] |= BASE_UPDATE;
        // Occasionally a plausible hump rides along: the report is still a
        // base snapshot and must emit nothing.
        if iteration % 3 == 0 {
            data = hump_report(&mut rng);
            data[DATALEN - 1] |= BASE_UPDATE;
        }
        if first {
            let _ = geyser.report(&seed).expect("64 bytes");
            first = false;
        }
        let before = geyser.position();
        let event = catch(SEED, iteration, &data, || {
            geyser.report(&data).expect("64-byte report")
        });
        assert!(event.is_none(), "a BASE_UPDATE report emitted motion");
        assert_eq!(geyser.position(), before, "a BASE_UPDATE moved the pointer");
    }
}

#[test]
fn fuzz_wrong_length_is_refused_and_leaves_state_alone() {
    const SEED: u64 = 0x5EED_0104_0000_0104;
    let mut rng = Rng::new(SEED);
    let mut with_bad = Geyser::new();
    // A twin that never sees the refused reports: every observable must
    // stay equal, proving a refusal does not mutate the decoder state.
    let mut clean = Geyser::new();
    for iteration in 0..10_000 {
        let mut good = [0u8; DATALEN];
        rng.fill(&mut good);
        good[DATALEN - 1] &= !BASE_UPDATE; // keep the pipeline running
        let len = rng.below(2 * DATALEN);
        if len != DATALEN {
            let bad: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
            catch(SEED, iteration, &bad, || {
                let before = with_bad.position();
                assert!(with_bad.report(&bad).is_err(), "length {len} accepted");
                assert_eq!(with_bad.position(), before);
            });
        }
        let a = with_bad.report(&good);
        let b = clean.report(&good);
        assert_eq!(a, b, "the refused report changed later decoding");
        assert_eq!(with_bad.position(), clean.position());
    }
}
