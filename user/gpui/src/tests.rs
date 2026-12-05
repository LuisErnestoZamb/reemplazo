//! Host tests for pure logic only. No test calls a `userlib` syscall wrapper:
//! on the host those wrappers execute a real `int 0x80`. `Window::open` is
//! called only on inputs rejected before its syscall section.

use crate::app::{App, AppContext, Application};
use crate::canvas::Canvas;
use crate::color::Rgba;
use crate::element::{Element, ElementId, PaintContext, View};
use crate::entity::{Context, Entity, EntityId};
use crate::font::{ASCII_8X8, glyph_row};
use crate::geometry::{Bounds, Pixels, Point, Rect, Size, px};
use crate::window::{KeyEvent, Window, WindowError, classify};

const BG: Rgba = Rgba::rgb(0x1E, 0x24, 0x30);
const FG: Rgba = Rgba::rgb(0xF4, 0xF7, 0xFA);
const PANEL: Rgba = Rgba::rgb(0x40, 0xC0, 0xFF);

fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect<Pixels> {
    Rect {
        origin: Point { x: px(x), y: px(y) },
        size: Size {
            width: px(width),
            height: px(height),
        },
    }
}

fn size(width: i32, height: i32) -> Size<Pixels> {
    Size {
        width: px(width),
        height: px(height),
    }
}

fn with_canvas(width: i32, height: i32, f: impl FnOnce(&mut Canvas<'_>)) -> Vec<u32> {
    let mut buffer = vec![0u32; (width.max(0) * height.max(0)) as usize];
    f(&mut Canvas::new(&mut buffer, size(width, height)));
    buffer
}

// ---------------------------------------------------------------- geometry

#[test]
fn pixels_are_signed_i32_with_arithmetic() {
    assert_eq!(px(8) + px(4), px(12));
    assert_eq!(px(8) - px(12), px(-4));
    assert_eq!(px(8) * 2, px(16));
    assert_eq!(Pixels::default(), px(0));
    assert!(px(-1) < px(0));
    assert_eq!(px(200), Pixels(200));
}

#[test]
fn rect_edges_saturate_in_both_directions() {
    assert_eq!(rect(-5, -6, 10, 12).right(), px(5));
    assert_eq!(rect(-5, -6, 10, 12).bottom(), px(6));
    let high = rect(i32::MAX - 2, i32::MAX - 3, 10, 20);
    assert_eq!(high.right(), px(i32::MAX));
    assert_eq!(high.bottom(), px(i32::MAX));
    let low = rect(i32::MIN + 2, i32::MIN + 3, -10, -20);
    assert_eq!(low.right(), px(i32::MIN));
    assert_eq!(low.bottom(), px(i32::MIN));
}

#[test]
fn rect_contains_is_inclusive_origin_exclusive_edge() {
    let rectangle = rect(0, 0, 10, 10);
    assert!(rectangle.contains(px(0), px(0)));
    assert!(rectangle.contains(px(9), px(9)));
    assert!(!rectangle.contains(px(10), px(0)));
    assert!(!rectangle.contains(px(0), px(10)));
    assert!(!rectangle.contains(px(-1), px(0)));
    let negative = rect(-10, -10, 5, 5);
    assert!(negative.contains(px(-10), px(-10)));
    assert!(negative.contains(px(-6), px(-6)));
    assert!(!negative.contains(px(-5), px(-5)));
}

#[test]
fn rect_intersection_handles_negative_disjoint_and_edge_touching_shapes() {
    assert_eq!(
        rect(-10, -10, 50, 50).intersection(rect(0, 0, 100, 100)),
        Some(rect(0, 0, 40, 40))
    );
    assert_eq!(rect(0, 0, 10, 10).intersection(rect(20, 0, 10, 10)), None);
    assert_eq!(rect(0, 0, 10, 10).intersection(rect(10, 0, 10, 10)), None);
    assert_eq!(rect(0, 0, 10, 10).intersection(rect(0, 10, 10, 10)), None);
    assert_eq!(rect(0, 0, 0, 10).intersection(rect(-1, 0, 2, 10)), None);
    assert_eq!(
        rect(-20, -20, 5, 5).intersection(rect(-10, -20, 5, 5)),
        None
    );
}

// ------------------------------------------------------------------- color

#[test]
fn rgba_packs_the_native_word_and_drops_alpha() {
    assert_eq!(Rgba::rgb(0x12, 0x34, 0x56).to_rgb(), 0x0012_3456);
    assert_eq!(Rgba::rgb(0x12, 0x34, 0x56).a, 0xFF);
    assert_eq!(Rgba::from_rgba(1, 2, 3, 0x7F).to_rgb(), 0x0001_0203);
    assert_eq!(
        Rgba::from_rgba(1, 2, 3, 0x7F).to_rgb(),
        Rgba::from_rgba(1, 2, 3, 0xFF).to_rgb()
    );
}

#[test]
fn rgba_from_rgb_round_trips_and_masks_high_bits() {
    let color = Rgba::from_rgb(0x00AB_CD12);
    assert_eq!((color.r, color.g, color.b), (0xAB, 0xCD, 0x12));
    assert_eq!(color.to_rgb(), 0x00AB_CD12);
    assert_eq!(Rgba::from_rgb(0xFF12_3456).r, 0x12);
    assert_eq!(Rgba::from_rgb(0xFF12_3456).to_rgb(), 0x0012_3456);
}

// ------------------------------------------------------------------ canvas

#[test]
fn fill_rect_clips_on_every_side_and_writes_nothing_outside() {
    let at = |buffer: &[u32], x: i32, y: i32| buffer[y as usize * 100 + x as usize];
    let buffer = with_canvas(100, 100, |canvas| {
        canvas.fill_rect(rect(-5, 0, 20, 20), PANEL);
    });
    assert_eq!(at(&buffer, 0, 0), PANEL.to_rgb());
    assert_eq!(at(&buffer, 14, 19), PANEL.to_rgb());
    assert_eq!(at(&buffer, 15, 0), 0);

    let buffer = with_canvas(100, 100, |canvas| {
        canvas.fill_rect(rect(85, 0, 20, 20), PANEL);
    });
    assert_eq!(at(&buffer, 99, 19), PANEL.to_rgb());
    assert_eq!(at(&buffer, 84, 0), 0);

    let buffer = with_canvas(100, 100, |canvas| {
        canvas.fill_rect(rect(0, -5, 20, 20), PANEL);
    });
    assert_eq!(at(&buffer, 19, 14), PANEL.to_rgb());
    assert_eq!(at(&buffer, 19, 15), 0);

    let buffer = with_canvas(100, 100, |canvas| {
        canvas.fill_rect(rect(0, 85, 20, 20), PANEL);
    });
    assert_eq!(at(&buffer, 19, 99), PANEL.to_rgb());
    assert_eq!(at(&buffer, 0, 84), 0);
}

#[test]
fn fill_rect_with_negative_origin_clips_exactly() {
    let buffer = with_canvas(100, 100, |canvas| {
        canvas.fill_rect(rect(-10, -10, 50, 50), PANEL);
    });
    assert_eq!(buffer[0], PANEL.to_rgb());
    assert_eq!(buffer[39 * 100 + 39], PANEL.to_rgb());
    assert_eq!(buffer[40 * 100 + 40], 0);
}

#[test]
fn fill_rect_writes_nothing_outside_declared_extent() {
    // The oversized backing makes this a test of geometric clipping, not just
    // slice-bounds checks: without the intersection, x=4 is writable memory.
    let mut backing = [0u32; 64];
    let mut canvas = Canvas::new(&mut backing, size(4, 4));
    canvas.fill_rect(rect(4, 0, 2, 2), PANEL);
    canvas.fill_rect(rect(0, 4, 2, 2), PANEL);
    assert_eq!(backing, [0u32; 64]);
}

#[test]
fn hostile_extents_neither_panic_nor_wrap() {
    let canvas_rect = rect(0, 0, 100, 100);

    // 1. Negative origin, wholly outside the canvas: the intersection is empty,
    //    so nothing is painted and no row loop runs. This pins the disjoint
    //    classification, not an overflow.
    let buffer = with_canvas(100, 100, |canvas| {
        canvas.fill_rect(rect(i32::MIN, i32::MIN, 1, 1), PANEL);
    });
    assert!(buffer.iter().all(|&word| word == 0));

    // 2. Zero size: an empty rect has no intersection, and its row loop is
    //    empty even before clipping, so it cannot hang and must paint nothing.
    assert_eq!(rect(50, 50, 0, 100).intersection(canvas_rect), None);
    assert_eq!(rect(50, 50, 100, 0).intersection(canvas_rect), None);
    let buffer = with_canvas(100, 100, |canvas| {
        canvas.fill_rect(rect(50, 50, 0, 100), PANEL);
        canvas.fill_rect(rect(50, 50, 100, 0), PANEL);
        canvas.fill_rect(rect(50, 50, 0, 0), PANEL);
    });
    assert!(buffer.iter().all(|&word| word == 0));

    // 3. The geometric clip is load-bearing. The backing allocation is larger
    //    than the declared 4x4 extent, so removing the clip would let these
    //    rects write inside the allocation but outside the canvas — turning
    //    this assertion red quickly, without a loop over a huge extent.
    let mut backing = [0u32; 64];
    let mut canvas = Canvas::new(&mut backing, size(4, 4));
    canvas.fill_rect(rect(4, 0, 2, 2), PANEL);
    canvas.fill_rect(rect(0, 4, 2, 2), PANEL);
    assert_eq!(backing, [0u32; 64]);

    // 4. Saturating i32::MAX extent: `1 + i32::MAX` overflows i32, so the right
    //    edge saturates at i32::MAX. The clip is computed before the row scan,
    //    reducing the rect to the bounded band x=1..100, which paints. With
    //    wrapping arithmetic `right()` would be i32::MIN, the intersection
    //    empty, and the assertions below fail.
    let rect_max = rect(1, 0, i32::MAX, 10);
    assert_eq!(rect_max.right(), px(i32::MAX));
    assert_eq!(rect_max.intersection(canvas_rect), Some(rect(1, 0, 99, 10)));
    let buffer = with_canvas(100, 100, |canvas| {
        canvas.fill_rect(rect_max, PANEL);
    });
    assert_eq!(buffer[0], 0, "x=0 is left of the clipped band");
    assert_eq!(buffer[1], PANEL.to_rgb(), "band starts at x=1");
    assert_eq!(buffer[99], PANEL.to_rgb(), "band reaches x=99");
    assert_eq!(buffer[100], 0, "y=1 is below the 10-row band");
}

#[test]
fn empty_canvas_and_short_slice_fail_closed() {
    let mut empty: [u32; 0] = [];
    let mut canvas = Canvas::new(&mut empty, Size::default());
    canvas.fill_rect(rect(0, 0, 10, 10), PANEL);
    assert_eq!(
        canvas.draw_text(Point { x: px(0), y: px(0) }, "hi", FG, BG, 1),
        0
    );
    assert_eq!(canvas.pixel(px(0), px(0)), None);

    let mut backing = [7u32; 4];
    let mut negative = Canvas::new(&mut backing, size(-5, 10));
    negative.clear(PANEL);
    assert_eq!(negative.pixel(px(0), px(0)), None);
    assert_eq!(backing, [7u32; 4]);

    let mut short = [9u32; 4];
    Canvas::new(&mut short, size(4, 4)).clear(PANEL);
    assert_eq!(short, [PANEL.to_rgb(); 4]);
}

#[test]
fn pixel_returns_none_outside_and_some_inside() {
    let mut buffer = with_canvas(8, 8, |canvas| canvas.clear(BG));
    let canvas = Canvas::new(&mut buffer, size(8, 8));
    assert_eq!(canvas.pixel(px(7), px(7)), Some(BG.to_rgb()));
    assert_eq!(canvas.pixel(px(8), px(0)), None);
    assert_eq!(canvas.pixel(px(-1), px(0)), None);
}

#[test]
fn stroke_rect_draws_only_the_original_outline_as_clipped() {
    let buffer = with_canvas(10, 10, |canvas| {
        canvas.stroke_rect(rect(2, 2, 6, 6), FG);
    });
    let at = |x: i32, y: i32| buffer[y as usize * 10 + x as usize];
    for point in [(2, 2), (7, 7), (2, 7), (7, 2)] {
        assert_eq!(at(point.0, point.1), FG.to_rgb());
    }
    assert_eq!(at(5, 5), 0);
    assert_eq!(at(1, 1), 0);

    let clipped = with_canvas(10, 10, |canvas| {
        canvas.stroke_rect(rect(8, 2, 6, 6), FG);
    });
    assert_eq!(clipped[4 * 10 + 8], FG.to_rgb(), "original left edge");
    assert_eq!(clipped[2 * 10 + 9], FG.to_rgb(), "clipped top edge");
    assert_eq!(clipped[4 * 10 + 9], 0, "no invented right edge");
}

// --------------------------------------------------------------- draw_text

#[test]
fn draw_text_paints_the_scene_g_glyph_exactly() {
    let buffer = with_canvas(200, 150, |canvas| {
        canvas.clear(BG);
        assert_eq!(
            canvas.draw_text(
                Point {
                    x: px(12),
                    y: px(56)
                },
                "GPUI",
                FG,
                BG,
                1
            ),
            32
        );
    });
    let at = |x: i32, y: i32| buffer[y as usize * 200 + x as usize];
    assert_eq!(at(12, 56), BG.to_rgb());
    assert_eq!(at(12, 58), FG.to_rgb());
    assert_eq!(at(11, 56), BG.to_rgb());
    assert_eq!(12 * 4 + 56 * 200 * 4, 44_848);
    assert_eq!(12 * 4 + 58 * 200 * 4, 46_448);
}

#[test]
fn non_ascii_and_control_characters_render_as_question() {
    let reference = with_canvas(64, 16, |canvas| {
        canvas.draw_text(Point { x: px(0), y: px(0) }, "?", FG, BG, 1);
    });
    let non_ascii = with_canvas(64, 16, |canvas| {
        canvas.draw_text(Point { x: px(0), y: px(0) }, "é", FG, BG, 1);
    });
    let control = with_canvas(64, 16, |canvas| {
        canvas.draw_text(Point { x: px(0), y: px(0) }, "\u{7}", FG, BG, 1);
    });
    assert_eq!(reference, non_ascii);
    assert_eq!(reference, control);
}

#[test]
fn draw_text_truncates_an_overlong_run_and_stops_advance() {
    let buffer = with_canvas(32, 8, |canvas| {
        assert_eq!(
            canvas.draw_text(Point { x: px(0), y: px(0) }, "ABCDEFGH", FG, BG, 1),
            32
        );
    });
    assert_eq!(buffer.len(), 32 * 8);
    let mut backing = vec![0u32; 32 * 8];
    assert_eq!(
        Canvas::new(&mut backing, size(32, 8)).draw_text(
            Point { x: px(0), y: px(0) },
            "AAAAAAAAAAAAAAAA",
            FG,
            BG,
            1,
        ),
        32
    );
}

#[test]
fn draw_text_scale_clamps_and_replicates_pixels() {
    for (requested, expected) in [(0, 8), (1, 8), (2, 16), (9, 16)] {
        let mut advance = 0;
        with_canvas(64, 32, |canvas| {
            advance = canvas.draw_text(Point { x: px(0), y: px(0) }, "G", FG, BG, requested);
        });
        assert_eq!(advance, expected);
    }
    let scaled = with_canvas(32, 32, |canvas| {
        canvas.draw_text(Point { x: px(0), y: px(0) }, "G", FG, BG, 2);
    });
    for (x, y) in [(0, 4), (1, 4), (0, 5), (1, 5)] {
        assert_eq!(scaled[y * 32 + x], FG.to_rgb());
    }
    assert_eq!(scaled[4 * 32 + 4], BG.to_rgb());
}

// -------------------------------------------------------------------- font

#[test]
fn font_table_shape_and_g_bitmap_are_exact() {
    assert_eq!(ASCII_8X8.len(), 128);
    assert!(ASCII_8X8.iter().all(|glyph| glyph.len() == 8));
    assert_eq!(core::mem::size_of_val(&ASCII_8X8), 1024);
    assert!(ASCII_8X8[b'?' as usize].iter().any(|&byte| byte != 0));
    assert_eq!(
        ASCII_8X8[b'G' as usize],
        [0x3C, 0x66, 0x03, 0x03, 0x73, 0x66, 0x7C, 0x00]
    );
}

#[test]
fn glyph_row_returns_exact_msb_left_rows() {
    assert_eq!(glyph_row(b'G', 0), 0x3C);
    assert_eq!(glyph_row(b'G', 1), 0x66);
    assert_eq!(glyph_row(b'G', 2), 0xC0);
    assert_eq!(glyph_row(b'G', 4), 0xCE);
}

#[test]
fn glyph_row_control_and_non_ascii_become_question() {
    for bad in [0x00u8, 0x07, 0x1F, 0x7F, 0x80, 0xFF] {
        for row in 0..8u8 {
            assert_eq!(glyph_row(bad, row), glyph_row(b'?', row));
        }
    }
    assert_eq!(glyph_row(b'?', 8), 0);
    assert_eq!(glyph_row(b'G', 255), 0);
}

// ---------------------------------------------------------------- classify

#[test]
fn classify_maps_the_live_abi_and_preserves_raw_codes() {
    assert_eq!(classify(b'A' as i64), Some(KeyEvent::Char(b'A')));
    assert_eq!(classify(0x20), Some(KeyEvent::Char(0x20)));
    assert_eq!(classify(0x7E), Some(KeyEvent::Char(0x7E)));
    for code in 0x01..=0x1F {
        assert_eq!(classify(code), Some(KeyEvent::Control(code as u8)));
    }
    assert_eq!(classify(0x7F), Some(KeyEvent::Control(0x7F)));
    assert_eq!(classify(0x80), Some(KeyEvent::Extended(0x80)));
    assert_eq!(classify(0x87), Some(KeyEvent::Extended(0x87)));
    for (code, key) in [
        (0x80, userlib::KEY_UP),
        (0x81, userlib::KEY_DOWN),
        (0x82, userlib::KEY_LEFT),
        (0x83, userlib::KEY_RIGHT),
        (0x84, userlib::KEY_HOME),
        (0x85, userlib::KEY_END),
        (0x86, userlib::KEY_PGUP),
        (0x87, userlib::KEY_PGDN),
    ] {
        assert_eq!(classify(code), Some(KeyEvent::Extended(key as u8)));
    }
}

#[test]
fn classify_fails_closed_for_none_and_out_of_abi_codes() {
    for code in [0, 0x88, 0xFF, -1, i64::MIN, i64::MAX] {
        assert_eq!(classify(code), None);
    }
}

// ------------------------------------------------------------- entity + app

#[test]
fn entities_have_monotonic_ids_and_copy_without_copy_state() {
    let mut app = App::new();
    let first_slot = core::cell::RefCell::new(0u32);
    let second_slot = core::cell::RefCell::new(String::new());
    let first: Entity<u32> = app.new(&first_slot, |cx| {
        assert_eq!(cx.entity_id(), EntityId(1));
        assert_eq!(*cx.state(), 0);
        *cx.state_mut() = 1;
    });
    let second = app.new(&second_slot, |cx| assert_eq!(cx.entity_id(), EntityId(2)));
    let first_copy = first;
    first.update(|value| *value += 41);
    first_copy.update(|value| *value += 1);
    assert_eq!(*first.read(), 43);
    assert_eq!(*first_copy.read(), 43);
    second.update(|text| text.push_str("gpui"));
    assert_eq!(second.read().as_str(), "gpui");
    assert_eq!(
        app.new(&core::cell::RefCell::new((1, 2)), |_| {}).id(),
        EntityId(3)
    );
}

#[test]
fn entity_update_panics_on_a_conflicting_borrow_without_overwriting() {
    let slot = core::cell::RefCell::new(7u32);
    let mut app = App::new();
    let entity = app.new(&slot, |_| {});
    let guard = entity.read();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        entity.update(|value| *value += 1);
    }));
    assert!(result.is_err());
    assert_eq!(*guard, 7);
    drop(guard);
    entity.update(|value| *value += 1);
    assert_eq!(*entity.read(), 8);
}

// ------------------------------------------------------------- window (pure)

#[test]
fn window_bounds_is_the_client_rectangle() {
    let window = Window::from_parts(size(200, 150));
    let bounds: Bounds<Pixels> = window.bounds();
    assert_eq!(bounds.origin, Point { x: px(0), y: px(0) });
    assert_eq!(bounds.size, size(200, 150));
}

#[test]
fn draw_on_an_unopened_window_reports_not_open_without_a_syscall() {
    // `from_parts` builds the zero-surface/null-pixel state that `Window::open`
    // would produce after a failed map, so `draw` must report `NotOpen` and
    // issue no syscall (packet §7.2: no host test may call a userlib wrapper).
    let mut window = Window::from_parts(size(200, 150));
    assert_eq!(
        window.draw(&Panel { fill: PANEL }),
        Err(WindowError::NotOpen)
    );
}

#[test]
fn window_open_refuses_bad_geometry_without_a_syscall() {
    for bad in [
        size(75, 34),
        size(76, 33),
        size(0, 150),
        size(-1, 150),
        size(150, 0),
        size(150, -1),
        size(1281, 150),
        size(200, 801),
        size(i32::MIN, i32::MAX),
        size(i32::MAX, i32::MAX),
    ] {
        assert!(matches!(
            Window::open(px(660), px(420), bad, "gpui"),
            Err(WindowError::BadGeometry)
        ));
    }
}

#[test]
fn window_open_refuses_bad_titles_without_a_syscall() {
    let geometry = size(200, 150);
    let long = "x".repeat(25);
    for bad in [long.as_str(), "café", "tab\t", "line\n", "delete\u{7f}"] {
        assert!(matches!(
            Window::open(px(0), px(0), geometry, bad),
            Err(WindowError::BadTitle)
        ));
    }
}

// --------------------------------------------------------- retained painting

struct Panel {
    fill: Rgba,
}

impl Element for Panel {
    fn id(&self) -> ElementId {
        ElementId::Named("panel")
    }

    fn paint(&self, cx: &mut PaintContext<'_>, bounds: Bounds<Pixels>) {
        let inner = Rect {
            origin: bounds.origin + Point { x: px(8), y: px(8) },
            size: Size {
                width: bounds.size.width - px(16),
                height: bounds.size.height - px(16),
            },
        };
        cx.canvas_mut().fill_rect(inner, self.fill);
    }
}

#[test]
fn element_paint_receives_signed_bounds_and_a_window_id() {
    let mut buffer = vec![0u32; 100 * 100];
    let mut cx = PaintContext::new(Canvas::new(&mut buffer, size(100, 100)), EntityId(9));
    let element = Panel { fill: PANEL };
    fn assert_view<T: View>(_: &T) {}
    assert_view(&element);
    assert_eq!(element.id(), ElementId::Named("panel"));
    assert_eq!(cx.window_id(), EntityId(9));
    element.paint(&mut cx, rect(0, 0, 100, 100));
    assert_eq!(cx.canvas().size(), size(100, 100));
    assert_eq!(cx.canvas().pixel(px(8), px(8)), Some(PANEL.to_rgb()));
    assert_eq!(cx.canvas().pixel(px(7), px(7)), Some(0));
    assert_eq!(cx.canvas().pixel(px(91), px(91)), Some(PANEL.to_rgb()));
    assert_eq!(cx.canvas().pixel(px(92), px(92)), Some(0));

    let mut negative_buffer = vec![0u32; 100 * 100];
    let mut negative_cx = PaintContext::new(
        Canvas::new(&mut negative_buffer, size(100, 100)),
        EntityId(9),
    );
    element.paint(&mut negative_cx, rect(-50, -50, 100, 100));
    assert_eq!(
        negative_cx.canvas().pixel(px(0), px(0)),
        Some(PANEL.to_rgb())
    );
    assert_eq!(negative_cx.canvas().pixel(px(-1), px(0)), None);
}

#[test]
fn entry_points_are_constructible_downstream() {
    let _app = App::new();
    let _app_default = App::default();
    let _entry = Application::new();
    fn construct_default<T: Default>() {
        let _ = T::default();
    }
    construct_default::<Application>();
}
