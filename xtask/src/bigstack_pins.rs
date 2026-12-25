//! Source projections for the bigstack overflow guard (G7 F2).
//!
//! The host cannot run the kernel (D-11) and the overflow is a memory
//! corruption, not a return value, so these pins guard the wiring the lanes
//! cannot see: the canary is armed at the stack base *before* the switch and
//! checked *after* it, a smash is loud and fail-closed, the depth probe
//! stays diagnostic, and the installer's kernel-image range is registered
//! only after the capture and re-read before the install path consumes it.
//!
//! Layout evidence (production link, `target/production-iso-root/boot/kernel.elf`):
//! `install::payloads::KERNEL_COPY` spans `0x105f3f2..0x145f3f2` and
//! `BIG_STACK` starts at `0x145f3f2` — exactly adjacent. The ordering is
//! linker-dependent (other links separate them), which is why the guard is
//! a range check and not an assumption about layout.

#[cfg(test)]
pub(crate) mod tests {
    use crate::f15_pins::tests::{block_after, code, index_of};

    /// The raw (unprojected) source: string literals survive the projection
    /// only here, for pins on the exact emitted text (asm strings, `FATAL:`
    /// messages, markers).
    fn raw(relative: &str) -> String {
        std::fs::read_to_string(crate::repo_root().join(relative))
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"))
    }

    /// The stack stays 64 KiB (the asm hardcodes 65536) and the guard canary
    /// is written at the base before the paint, so the paint can never hide
    /// it.
    #[test]
    fn the_bigstack_is_64k_and_the_canary_sits_at_its_base() {
        let source = code("kernel/src/bigstack.rs");
        assert!(
            source.contains("const STACK_LEN: usize = 64 * 1024;"),
            "the stack size is the named STACK_LEN"
        );
        assert!(
            source.contains("static mut BIG_STACK: [u8; STACK_LEN]"),
            "BIG_STACK is sized by STACK_LEN"
        );
        assert!(
            source.contains("assert!(STACK_LEN == 65536"),
            "the asm's hardcoded 65536 must stay tied to STACK_LEN"
        );

        let arm = block_after(&source, "fn arm()", "bigstack.rs");
        let canary = index_of(arm, "CANARY.iter()", "arm");
        let paint = index_of(arm, "write_bytes(base.add(CANARY.len()), PAINT", "arm");
        assert!(
            canary < paint,
            "the canary is written before the paint covers the rest ({canary} < {paint})"
        );
    }

    /// The guard runs around the switch: armed before the asm, checked after
    /// it (while the BUSY latch is still held).
    #[test]
    fn the_canary_is_armed_before_the_switch_and_checked_after_it() {
        let source = code("kernel/src/bigstack.rs");
        // Others may run during the work and the check: they wait for the network
        // stack, so nobody finds this one taken.
        let held = block_after(&source, "pub(crate) fn on_big_stack(", "bigstack.rs");
        let hold = index_of(held, "netstack::hold(true)", "on_big_stack");
        let work = index_of(held, "switch()", "on_big_stack");
        assert!(hold < work && work < index_of(held, "netstack::hold(false)", "on_big_stack"));
        assert_eq!(source.matches("switch()").count(), 2, "its only caller");
        let hash = block_after(&source, "fn hash_range(", "bigstack.rs");
        assert!(hash.contains("power::window()") && hash.contains("turn::share()"));
        let on = block_after(&source, "fn switch() ->", "bigstack.rs");
        let arm = index_of(on, "arm();", "on_big_stack");
        let switch = index_of(on, "core::arch::asm!", "on_big_stack");
        let check = index_of(on, "check();", "on_big_stack");
        assert!(
            arm < switch,
            "arm before the stack switch ({arm} < {switch})"
        );
        assert!(
            switch < check,
            "check after the stack switch ({switch} < {check})"
        );
        let latch_release = index_of(&on[check..], "BUSY.store(false", "on_big_stack");
        assert!(
            latch_release > 0,
            "the latch is released only after the check (it is at +{latch_release})"
        );
    }

    /// A smashed canary is a loud `FATAL` + halt, never a silent continue.
    #[test]
    fn the_canary_failure_is_loud_and_fail_closed() {
        let source = raw("kernel/src/bigstack.rs");
        let check = block_after(&source, "fn check()", "bigstack.rs");
        assert!(
            check.contains("FATAL: bigstack overflow"),
            "the failure names the overflow"
        );
        assert!(
            check.contains("crate::halt()"),
            "the failure halts instead of continuing on a corrupted stack"
        );
        // The failure path must not fall through to the depth report.
        let fatal = index_of(check, "FATAL: bigstack overflow", "check");
        let halt = index_of(check, "crate::halt()", "check");
        let report = index_of(check, "serial_println!", "check");
        assert!(
            fatal < halt && halt < report,
            "the FATAL+halt precedes the normal report ({fatal} < {halt} < {report})"
        );
    }

    /// The neighbour range is hashed at registration and re-read on every
    /// check; a mismatch halts.
    #[test]
    fn an_overflow_into_the_neighbours_is_caught_by_the_range_guard() {
        let source = code("kernel/src/bigstack.rs");
        let register = block_after(&source, "pub(crate) fn guard_range(", "bigstack.rs");
        let hash = index_of(register, "hash_range(start, len)", "guard_range");
        let armed = index_of(register, "GUARDED_STATE.store(1", "guard_range");
        assert!(
            hash < armed,
            "the baseline is taken before the range is armed ({hash} < {armed})"
        );

        let check = block_after(
            &source,
            "pub(crate) fn guarded_range_intact(",
            "bigstack.rs",
        );
        let recompute = index_of(check, "let got = hash_range(start, len)", "intact");
        let compare = index_of(check, "if got != expected", "intact");
        let halt = index_of(check, "crate::halt()", "intact");
        assert!(
            recompute < compare && compare < halt,
            "re-read, compare, then halt ({recompute} < {compare} < {halt})"
        );

        let switch_back = block_after(&source, "fn check()", "bigstack.rs");
        assert!(
            switch_back.contains("guarded_range_intact()"),
            "every switch-back re-reads the registered range"
        );
    }

    /// `KERNEL_COPY` is registered only after the capture wrote it, and
    /// verified before the install path reads it.
    #[test]
    fn the_kernel_copy_is_registered_after_capture_and_verified_before_use() {
        let payloads = code("kernel/src/install/payloads.rs");
        let capture = block_after(&payloads, "pub(crate) fn capture_modules(", "payloads.rs");
        let copy = index_of(capture, "copy_nonoverlapping", "capture_modules");
        let register = index_of(capture, "crate::bigstack::guard_range(", "capture_modules");
        assert!(
            copy < register,
            "the range is registered only after the copy ({copy} < {register})"
        );
        assert!(
            capture.contains("KERNEL_MODULE_CAP"),
            "the whole static is guarded, not just the captured length"
        );

        let image = block_after(&payloads, "pub(super) fn kernel_image(", "payloads.rs");
        let verify = index_of(image, "verify_kernel_copy()", "kernel_image");
        let consume = index_of(image, "from_raw_parts", "kernel_image");
        assert!(
            verify < consume,
            "verify before handing the bytes out ({verify} < {consume})"
        );

        let verify = block_after(
            &payloads,
            "pub(crate) fn verify_kernel_copy(",
            "payloads.rs",
        );
        assert!(
            verify.contains("crate::bigstack::guarded_range_intact()"),
            "the check delegates to the bigstack range guard"
        );
        let raw_verify = raw("kernel/src/install/payloads.rs");
        assert!(
            raw_verify.contains("KERNEL_COPY_OK"),
            "the first successful check prints the marker"
        );
    }
}
