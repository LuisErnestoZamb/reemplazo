//! Host-side source projections for the F1.5 polish feature (D-49).
//!
//! The kernel is never host-tested (D-11), so — exactly like `ual6_pins` —
//! these tests inspect the shipped source rather than a model of it. They
//! are structural guards: they pin **where** the two measured fixes are
//! wired, not that the wiring is correct. The runtime proof is the QEMU
//! lanes (`cargo xtask tabshell`) and, for the real defect, the operator's
//! hardware re-boot (D-49 §3).
//!
//! # The projection is comment- and literal-aware
//!
//! This is the `ual6_pins` sanitizer's contract (itself a port of
//! `abi.rs`'s `CodeNormalizer`): `//` and nested `/* */` comments are
//! removed with state carried across lines, and string, raw-string and
//! char-literal bodies are blanked while their quotes and every physical
//! line are kept. A comment (line **or** block) and a literal therefore
//! cannot satisfy a needle, and no needle can match across two physical
//! lines — the layer-B review's F2 (`MUT-D`: moving the policy call and the
//! park into a block comment left all five pins green). The negative
//! controls below are committed with the projection.

#[cfg(test)]
mod tests {
    use crate::repo_root;

    // --- the sanitizer: `ual6_pins`'s projection (ported from abi.rs) -------

    #[derive(Default)]
    struct CodeNormalizer {
        block_comment_depth: usize,
        in_string: bool,
        raw_string_hashes: Option<usize>,
    }

    fn push_blanked_literal(output: &mut String, literal: &str) {
        output.extend(literal.chars().map(|_| ' '));
    }

    fn next_char_len(text: &str, index: usize) -> usize {
        text[index..]
            .chars()
            .next()
            .expect("index is inside the source line")
            .len_utf8()
    }

    fn raw_string_prefix(text: &str, start: usize) -> Option<(usize, usize)> {
        let bytes = text.as_bytes();
        if bytes.get(start) != Some(&b'r') {
            return None;
        }
        let mut cursor = start + 1;
        let mut hashes = 0;
        while bytes.get(cursor) == Some(&b'#') {
            hashes += 1;
            cursor += 1;
        }
        (bytes.get(cursor) == Some(&b'"')).then_some((cursor + 1, hashes))
    }

    fn raw_string_end(text: &str, mut index: usize, hashes: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        while index < bytes.len() {
            if bytes[index] == b'"' {
                let end = index + 1 + hashes;
                if end <= bytes.len() && bytes[index + 1..end].iter().all(|byte| *byte == b'#') {
                    return Some(end);
                }
            }
            index += next_char_len(text, index);
        }
        None
    }

    fn quoted_end(text: &str, mut index: usize, quote: u8) -> Option<usize> {
        let bytes = text.as_bytes();
        while index < bytes.len() {
            if bytes[index] == b'\\' {
                index += 1;
                if index < bytes.len() {
                    index += next_char_len(text, index);
                }
            } else if bytes[index] == quote {
                return Some(index + 1);
            } else {
                index += next_char_len(text, index);
            }
        }
        None
    }

    fn lifetime_at(text: &str, start: usize) -> bool {
        let mut characters = text[start + 1..].char_indices();
        let Some((_, first)) = characters.next() else {
            return false;
        };
        (first == '_' || first.is_alphabetic()) && !matches!(characters.next(), Some((_, '\'')))
    }

    impl CodeNormalizer {
        /// Strip comments and blank literal bodies on one code line, carrying
        /// block-comment and string state across lines. Indentation and every
        /// physical line are preserved, so a function's closing `}` stays a
        /// line of its own.
        fn strip(&mut self, line: &str) -> String {
            let bytes = line.as_bytes();
            let mut output = String::with_capacity(line.len());
            let mut index = 0;
            while index < bytes.len() {
                if self.block_comment_depth > 0 {
                    if line[index..].starts_with("/*") {
                        self.block_comment_depth += 1;
                        index += 2;
                    } else if line[index..].starts_with("*/") {
                        self.block_comment_depth -= 1;
                        index += 2;
                    } else {
                        index += next_char_len(line, index);
                    }
                    continue;
                }
                if let Some(hashes) = self.raw_string_hashes {
                    if let Some(end) = raw_string_end(line, index, hashes) {
                        let closing_start = end - 1 - hashes;
                        push_blanked_literal(&mut output, &line[index..closing_start]);
                        output.push_str(&line[closing_start..end]);
                        index = end;
                        self.raw_string_hashes = None;
                    } else {
                        push_blanked_literal(&mut output, &line[index..]);
                        index = bytes.len();
                    }
                    continue;
                }
                if self.in_string {
                    if let Some(end) = quoted_end(line, index, b'"') {
                        push_blanked_literal(&mut output, &line[index..end - 1]);
                        output.push('"');
                        index = end;
                        self.in_string = false;
                    } else {
                        push_blanked_literal(&mut output, &line[index..]);
                        index = bytes.len();
                    }
                    continue;
                }
                if line[index..].starts_with("//") {
                    break;
                }
                if line[index..].starts_with("/*") {
                    self.block_comment_depth = 1;
                    output.push(' ');
                    index += 2;
                    continue;
                }
                if let Some((content_start, hashes)) = raw_string_prefix(line, index) {
                    output.push_str(&line[index..content_start]);
                    index = content_start;
                    self.raw_string_hashes = Some(hashes);
                    continue;
                }
                if bytes[index] == b'"' {
                    output.push('"');
                    index += 1;
                    self.in_string = true;
                    continue;
                }
                if bytes[index] == b'\''
                    && !lifetime_at(line, index)
                    && let Some(end) = quoted_end(line, index + 1, b'\'')
                {
                    output.push('\'');
                    push_blanked_literal(&mut output, &line[index + 1..end - 1]);
                    output.push('\'');
                    index = end;
                    continue;
                }
                let length = next_char_len(line, index);
                output.push_str(&line[index..index + length]);
                index += length;
            }
            output
        }
    }

    /// The exact projection: comments stripped with state carried across
    /// lines, literal bodies blanked, every physical line kept separate.
    fn projection(source: &str) -> String {
        let mut normalizer = CodeNormalizer::default();
        source
            .lines()
            .map(|line| normalizer.strip(line))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Read a shipped source file through the projection.
    fn code(relative: &str) -> String {
        let text = std::fs::read_to_string(repo_root().join(relative))
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"));
        projection(&text)
    }

    fn index_of(haystack: &str, needle: &str, label: &str) -> usize {
        haystack
            .find(needle)
            .unwrap_or_else(|| panic!("{label}: missing `{needle}`"))
    }

    /// The brace-delimited body of the first block after `anchor`, matched on
    /// the sanitized text (a brace inside a comment or a literal cannot close
    /// it). Used instead of "the rest of the file", which silently widens a
    /// pin when a later function is appended (layer-B F2, low half).
    fn block_after<'a>(source: &'a str, anchor: &str, label: &str) -> &'a str {
        let anchor_at = index_of(source, anchor, label);
        let anchor = anchor.trim_end();
        // An anchor that already ends at the opening brace (`if x {`) must not
        // skip to a nested brace.
        let body = if anchor.ends_with('{') {
            &source[anchor_at + anchor.len()..]
        } else {
            let after = &source[anchor_at + anchor.len()..];
            let open = after
                .find('{')
                .unwrap_or_else(|| panic!("{label}: no block after `{anchor}`"));
            &after[open + 1..]
        };
        let mut depth = 1usize;
        for (offset, character) in body.char_indices() {
            match character {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &body[..offset];
                    }
                }
                _ => {}
            }
        }
        panic!("{label}: unclosed block after `{anchor}`")
    }

    // --- projection negative controls (F2) ----------------------------------

    /// A needle can never be satisfied by a comment (line or block, nested),
    /// a string, a raw string or a char literal. The positive control proves
    /// the projection still sees real code.
    #[test]
    fn the_projection_cannot_be_satisfied_by_comments_or_literals() {
        let needle = "mmpolicy::should_park_yield";
        for spoof in [
            format!("// {needle}"),
            format!("/// {needle}"),
            format!("/* {needle} */"),
            format!("/* outer /* {needle} */ still */"),
            format!("let _ = \"{needle}\";"),
            format!("let _ = r#\"{needle}\"#;"),
            format!("let _ = 'x'; // {needle}"),
        ] {
            let projected = projection(&spoof);
            assert!(
                !projected.contains(needle),
                "a comment or literal satisfied the needle: {spoof:?} => {projected:?}"
            );
        }
        let real = projection("let coalesce = mmpolicy::should_park_yield(last, now);");
        assert!(
            real.contains(needle),
            "the positive control must survive the projection: {real:?}"
        );
        // A block comment must not glue two tokens into a false needle.
        let glued = projection("mmpolicy::should_/* gap */park_yield");
        assert!(
            !glued.contains(needle),
            "a block comment must not be able to splice a needle: {glued:?}"
        );
    }

    // --- increment 1: the park path -----------------------------------------

    /// Increment 1: the yield-park policy is pure and host-tested in
    /// `mmpolicy`, and `sys_yield` consults it *and* the only park primitive
    /// the ring-3 path may use (`idle_syscall`, `sti; hlt; cli`).
    #[test]
    fn sys_yield_parks_through_the_ring3_safe_primitive() {
        let policy = code("mmpolicy/src/lib.rs");
        assert!(policy.contains("pub const fn should_park_yield"));
        assert!(policy.contains("pub const fn yield_should_switch"));
        assert!(policy.contains("pub const fn may_park_yield"));

        let syscall = code("kernel/src/userland/syscall.rs");
        let body = block_after(&syscall, "fn sys_yield(", "syscall.rs");
        assert!(body.contains("mmpolicy::yield_should_switch"));
        assert!(body.contains("crate::power::idle_syscall()"));
        // The HLT is never taken inside the scheduler's IrqGuard: the park
        // call site must be in `sys_yield`, not in `schedule`.
        let sched = code("kernel/src/userland/sched.rs");
        let schedule = block_after(&sched, "pub fn schedule(", "sched.rs");
        assert!(
            !schedule.contains("idle_syscall"),
            "the HLT must not move into schedule()'s IrqGuard"
        );
    }

    /// Layer-A F1 (HIGH): a park is legal **only** on a context the scheduler
    /// did not switch. `yield_should_switch` must gate the switch (a coalesced
    /// yield never hands off), and `may_park_yield(next != frame)` must gate
    /// the park. Re-introducing the F1.5 `|| coalesce` park turns this red.
    #[test]
    fn sys_yield_parks_only_on_an_unswitched_context() {
        let syscall = code("kernel/src/userland/syscall.rs");
        let body = block_after(&syscall, "fn sys_yield(", "syscall.rs");
        assert!(
            body.contains("let switched = next != frame;"),
            "the park decision must be derived from the scheduler's own outcome"
        );
        let gate = index_of(body, "mmpolicy::yield_should_switch(", "sys_yield");
        let switch = index_of(body, "yield_current(", "sys_yield");
        assert!(
            gate < switch,
            "the coalescing decision must gate the switch, not follow it"
        );
        let policy = index_of(body, "mmpolicy::may_park_yield(", "sys_yield");
        let park = index_of(body, "idle_syscall(", "sys_yield");
        assert!(
            policy < park,
            "the park must be gated by the policy, never taken directly"
        );
        // The guard must be **exactly** the policy call: `if switched ||
        // may_park_yield(switched)` would re-open the violation while keeping
        // the symbol present.
        let guard = index_of(body, "if mmpolicy::may_park_yield(", "sys_yield");
        let after_guard = &body[guard + "if ".len()..];
        let brace = after_guard
            .find('{')
            .expect("the park guard must open a block");
        assert_eq!(
            after_guard[..brace].trim(),
            "mmpolicy::may_park_yield(switched)",
            "the park guard must be exactly the policy call"
        );
        assert!(
            !body.contains("|| coalesce"),
            "a switched context must never park (the layer-A F1 identity violation)"
        );
    }

    /// Layer-A F2: the USB stall bound is cadence-independent. The poll body
    /// must use `mmpolicy::stalled_frame_step` (one step per observed frame
    /// value) and must not reintroduce a poll counter.
    #[test]
    fn usb_stall_bound_is_cadence_independent() {
        let usb = code("kernel/src/usb.rs");
        let body = block_after(&usb, "fn poll_interrupt_async(", "usb.rs");
        assert!(
            body.contains("mmpolicy::stalled_frame_step("),
            "the stall bound must be the distinct-frame step"
        );
        assert!(
            !body.contains("int_stalled_polls"),
            "a poll-count bound latches the USB pipe dead inside one frame"
        );
        let policy = code("mmpolicy/src/lib.rs");
        assert!(policy.contains("pub const fn stalled_frame_step"));
        assert!(policy.contains("pub const STALLED_FRAME_LIMIT"));
    }

    /// Layer-A F3: a refused pointer report on the USB path is observable,
    /// and `dropped_packets` reports the union of both sources.
    #[test]
    fn the_usb_pointer_drop_is_observable() {
        let usb = code("kernel/src/usb.rs");
        // The diagnostic's message is a string literal (blanked by the
        // projection); the refusal branch and the print are code.
        let refusal = block_after(&usb, "if !accepted {", "usb.rs pointer drop");
        assert!(
            refusal.contains("serial_println!"),
            "a refused USB pointer report must print one diagnostic"
        );
        let mouse = code("kernel/src/mouse.rs");
        let dropped = block_after(&mouse, "pub fn dropped_packets(", "mouse.rs");
        assert!(
            !dropped.contains("AVAILABLE"),
            "dropped_packets must report the USB source too, not be PS/2-gated"
        );
        let inject = block_after(&mouse, "pub(crate) fn inject_event(", "mouse.rs");
        assert!(
            inject.contains("state.queue.push(event)") && !inject.contains("let _ ="),
            "inject_event must return the push result to its caller"
        );
    }

    /// Increment 1 (wakeup audit): IRQ0 is accounted **before** the
    /// scheduler hook runs, so a park is always woken within one tick.
    #[test]
    fn irq0_accounts_the_tick_before_the_scheduler_hook() {
        let idt = code("kernel/src/idt.rs");
        let arm = index_of(&idt, "32 => {", "idt.rs IRQ0 arm");
        let arm_body = &idt[arm..];
        let tick = index_of(arm_body, "crate::pit::tick()", "IRQ0 arm");
        let on_tick = index_of(arm_body, "crate::pit::on_tick(frame)", "IRQ0 arm");
        assert!(
            tick < on_tick,
            "the tick must be accounted before on_tick can park a process"
        );
    }

    // --- F1: both ring-3 poll loops park ------------------------------------

    /// §7-1 / layer-B F1: the **app** poll loop must park every iteration.
    /// Its only park is the coalescing `sys_yield`; deleting it (MUT-E) or
    /// replacing it with a spin (MUT-P) leaves the app polling at full speed,
    /// which starves the shell and brings the fan back — the D-49 defect.
    #[test]
    fn ring3_app_loop_parks_each_iteration() {
        let app = code("user/tabshell/src/app.rs");
        let run = block_after(&app, "pub fn run(child:", "app.rs run");
        let loop_body = block_after(run, "loop {", "app.rs poll loop");
        assert!(
            loop_body.contains("sys::ipc_recv("),
            "the app loop must still drain its inbox"
        );
        assert!(
            loop_body.contains("sys::yield_now()"),
            "the app poll loop must park every iteration (D-49 §7-1); a loop without the \
             coalescing yield spins at full speed and starves the shell"
        );
    }

    /// §7-1 / layer-B F1 (shell half): the shell's loop waits on the parking
    /// event service with a **positive** deadline, then yields. A `0` ms
    /// timeout (MUT-Q) turns the parking wait into a polling one.
    #[test]
    fn shell_waits_on_the_event_service_then_yields() {
        let shell = code("user/tabshell/src/shell.rs");
        let run = block_after(&shell, "pub fn run() -> !", "shell.rs run");
        let wait = index_of(run, "sys::gfx_wait_event(", "shell.rs run loop");
        let after = &run[wait + "sys::gfx_wait_event(".len()..];
        let close = after.find(')').expect("the event wait call must close");
        let arguments = &after[..close];
        let timeout = arguments.rsplit(',').next().unwrap_or("").trim().to_owned();
        let ticks: u64 = timeout.parse().unwrap_or_else(|error| {
            panic!(
                "the event wait's deadline must be a positive integer literal, found {timeout:?}: {error}"
            )
        });
        assert!(
            ticks > 0,
            "the event wait must carry a positive deadline; 0 ms is a poll, not a park"
        );
        assert!(
            run[wait..].contains("sys::yield_now()"),
            "the run loop must yield to a runnable app after the parking wait"
        );
        assert!(run.contains("EventRecord::from_bytes"));
    }

    // --- increment 3: the pointer path --------------------------------------

    /// Increment 3: the tab-shell branch initialises the pointer before the
    /// ring-3 handoff, and the event pump polls the USB pointer into the
    /// compositor's motion-only API.
    #[test]
    fn tabshell_initialises_the_pointer_and_the_pump_feeds_the_cursor() {
        let main = code("kernel/src/main.rs");
        // The mode diagnostic is a string literal (blanked by the
        // projection); the branch itself is code.
        let branch = block_after(&main, "if tabshell {", "main.rs tab-shell branch");
        let mouse = index_of(branch, "mouse::init()", "tabshell branch");
        let boot = index_of(branch, "crate::userland::boot_proof()", "tabshell branch");
        assert!(mouse < boot, "the pointer must be up before ring 3 starts");

        let pump = code("kernel/src/userland/gfx_event.rs");
        assert!(pump.contains("crate::usb::poll_pointer()"));
        assert!(pump.contains("crate::mouse::poll()"));
        assert!(pump.contains("pointer_move("));

        let compositor = code("kernel/src/gfx/compositor.rs");
        assert!(compositor.contains("pub fn pointer_move("));

        let usb = code("kernel/src/usb.rs");
        assert!(usb.contains("find_boot_mouse("));
        assert!(usb.contains("pub fn poll_pointer("));
        assert!(usb.contains("pub fn pointer_available("));
    }

    /// The USB pointer is fail-soft: the driver's runtime failure latches the
    /// pipe dead and must not halt, and a pointer probe failure is logged.
    #[test]
    fn the_usb_pointer_degrades_instead_of_halting() {
        let usb = code("kernel/src/usb.rs");
        let body = block_after(&usb, "pub fn poll_pointer(", "usb.rs");
        assert!(
            !body.contains("halt()") && !body.contains("fatal("),
            "a pointer runtime failure must latch the pipe dead, never halt"
        );
        assert!(body.contains("dead = true"));
    }

    /// D-44 / layer-B F3: `pointer_move` is **motion-only**. The ring-3 pump
    /// reaches the compositor only through it, so a silent focus/raise on
    /// motion (MUT-L) would be a product defect no host test could see. The
    /// focus/raise path (`raise_and_focus`, reached from `handle_mouse`) is
    /// the desktop/WM input path, never the ring-3 one.
    #[test]
    fn pointer_move_is_motion_only() {
        let compositor = code("kernel/src/gfx/compositor.rs");
        let body = block_after(&compositor, "pub fn pointer_move(", "compositor.rs");
        for forbidden in ["raise_and_focus", "focused", "dragging", "self.order"] {
            assert!(
                !body.contains(forbidden),
                "pointer_move must stay motion-only (D-44 §7-2): found {forbidden:?}"
            );
        }
        assert!(
            body.contains("self.dirty = true"),
            "a motion must still request the cursor repaint"
        );
    }
}
