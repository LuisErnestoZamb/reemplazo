use compositor_miri_model::{install_compositor, with_compositor};

fn main() {
    // The outer Option identifies a missing singleton independently of any
    // value (including a refusal) returned by an actually invoked closure.
    assert_eq!(with_compositor(|_| 0_u8), None);
    install_compositor();
    let refused = with_compositor(|_| -> Result<(), &'static str> { Err("refused") });
    assert_eq!(refused, Some(Err("refused")));

    // Sequential scoped accesses, including pixel mutation and readback, are
    // the shape that must remain Miri-clean.
    with_compositor(|compositor| {
        compositor.pixels[0] = 0x00C0_FFEE;
    })
    .expect("compositor installed");
    assert_eq!(
        with_compositor(|compositor| compositor.pixels[0]),
        Some(0x00C0_FFEE)
    );

    // A nested acquisition cannot be rejected by lexical lifetimes because the
    // singleton is independent of the outer reference. The dynamic guard must
    // panic before aliasing it, then unwind cleanly and permit later access.
    let panic_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let nested = std::panic::catch_unwind(|| {
        with_compositor(|outer| {
            outer.pixels[1] = 7;
            let _ = with_compositor(|inner| {
                inner.pixels[1] = 9;
            });
        });
    });
    std::panic::set_hook(panic_hook);
    assert!(nested.is_err(), "nested acquisition was not refused");
    assert_eq!(
        with_compositor(|compositor| compositor.pixels[1]),
        Some(7),
        "the outer borrow did not survive the refused nested call"
    );

    println!("COMPOSITOR_MIRI_OK");
}
