//! The pointer moves over the panel and changes nothing else (ledger D-54).

use super::KEY_STEP_TIMEOUT;
use super::drive::Desk;
use crate::wmtest::Ppm;
use std::time::Instant;

/// `CURSOR_W` and `CURSOR_H` in `kernel/src/gfx/compositor.rs`.
const WIDTH: i32 = 12;
const HEIGHT: i32 = 18;

/// Steps smaller than the pointer, so that every report merges the erased
/// rectangle with the new one, back to where they began. The way up is last: a
/// merge that loses the erased rectangle's bottom rows then stays visible,
/// instead of being painted over on the way back down.
const LOOP: [(i32, i32); 12] = [
    (4, 0),
    (4, 0),
    (4, 0),
    (0, 4),
    (0, 4),
    (0, 4),
    (-4, 0),
    (-4, 0),
    (-4, 0),
    (0, -4),
    (0, -4),
    (0, -4),
];

/// On a panel where nothing else moves, with the pointer parked.
pub(super) fn leaves_no_trail(desk: &mut Desk<'_>) -> Result<(), String> {
    const STEP: (i32, i32) = (40, 20);
    let from = desk.pointer();
    let before = desk.panel()?;
    desk.travel(STEP)?;
    until(desk, "the pointer moved", |now| {
        moved(&before, now, from, STEP)
    })?;
    let before = desk.panel()?;
    for (dx, dy) in LOOP {
        desk.nudge(dx, dy)?;
    }
    // The machine reads the pointer every tick; the last steps may be on
    // their way still.
    until(desk, "the pointer left no trail", |now| same(&before, now))
}

fn until(
    desk: &mut Desk<'_>,
    what: &str,
    check: impl Fn(&Ppm) -> Result<(), String>,
) -> Result<(), String> {
    let deadline = Instant::now() + KEY_STEP_TIMEOUT;
    loop {
        match check(&desk.panel()?) {
            Ok(()) => {
                println!("desktoptest: {what}");
                return Ok(());
            }
            Err(e) if Instant::now() >= deadline => return Err(format!("not {what}: {e}")),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(150)),
        }
    }
}

/// Every pixel that is not the same in both.
fn changed(before: &Ppm, now: &Ppm) -> Result<Vec<(i32, i32)>, String> {
    if (before.width, before.height) != (now.width, now.height) || before.width == 0 {
        return Err("the frames have different sizes".into());
    }
    let (width, height) = (now.width as i32, now.height as i32);
    Ok((0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .filter(|&(x, y)| before.pixel(x, y) != now.pixel(x, y))
        .collect())
}

/// The pointer went from `old` by `step`: something changed where it is now,
/// and nothing outside there and where it was.
fn moved(before: &Ppm, now: &Ppm, old: (i32, i32), step: (i32, i32)) -> Result<(), String> {
    let new = (old.0 + step.0, old.1 + step.1);
    let within = |(x, y): (i32, i32), at: (i32, i32)| {
        (at.0..at.0 + WIDTH).contains(&x) && (at.1..at.1 + HEIGHT).contains(&y)
    };
    let changed = changed(before, now)?;
    if !changed.iter().any(|&pixel| within(pixel, new)) {
        return Err(format!("nothing changed at {new:?}"));
    }
    match changed
        .iter()
        .find(|&&pixel| !within(pixel, new) && !within(pixel, old))
    {
        Some(pixel) => Err(format!("pixel {pixel:?} changed too")),
        None => Ok(()),
    }
}

fn same(before: &Ppm, now: &Ppm) -> Result<(), String> {
    match changed(before, now)?[..] {
        [] => Ok(()),
        [first, ..] => Err(format!("pixel {first:?} is not as before")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(lit: &[(usize, usize)]) -> Ppm {
        let (width, height) = (100, 80);
        let mut bytes = format!("P6\n{width} {height}\n255\n").into_bytes();
        let body = bytes.len();
        bytes.resize(body + width * height * 3, 0);
        for (x, y) in lit {
            bytes[body + (y * width + x) * 3] = 0xFF;
        }
        Ppm::parse(&bytes).unwrap()
    }

    #[test]
    fn only_the_pointers_two_places_may_change() {
        let (old, step) = ((10, 10), (40, 20));
        let before = frame(&[(10, 10)]);
        assert!(moved(&before, &frame(&[(50, 30)]), old, step).is_ok());
        // It did not move, went elsewhere, or something else changed.
        assert!(moved(&before, &before, old, step).is_err());
        assert!(moved(&before, &frame(&[]), old, step).is_err());
        assert!(moved(&before, &frame(&[(50, 48)]), old, step).is_err());
        assert!(moved(&before, &frame(&[(50, 30), (62, 30)]), old, step).is_err());
    }

    #[test]
    fn one_pixel_is_a_trail() {
        assert!(same(&frame(&[(10, 10)]), &frame(&[(10, 10)])).is_ok());
        assert!(same(&frame(&[]), &frame(&[(10, 27)])).is_err());
        assert_eq!(
            LOOP.iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1)),
            (0, 0)
        );
        assert!(
            LOOP.iter()
                .all(|step| step.0.abs() < WIDTH && step.1.abs() < HEIGHT)
        );
        assert!(LOOP.last().unwrap().1 < 0);
        let kernel = crate::f15_pins::tests::code("kernel/src/gfx/compositor.rs");
        assert!(kernel.contains("const CURSOR_W: u32 = 12;"));
        assert!(kernel.contains("const CURSOR_H: u32 = 18;"));
    }
}
