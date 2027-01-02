//! Host-side source projections for the F1.5 polish feature (D-49).
//!
//! The kernel is never host-tested (D-11), so — exactly like `ual6_pins` —
//! these tests inspect the shipped source rather than a model of it. They
//! are structural guards: they pin **where** the two measured fixes are
//! wired, not that the wiring is correct. The runtime proof is the QEMU
//! lanes (`cargo xtask desktoptest`) and, for the real defect, the operator's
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
//!
//! The projection also carries `ual6_pins`' **cfg-gate and brace-depth**
//! rules (the F1.5 delta review's R1): a needle inside a `#[cfg(...)]` item
//! (fail-closed: every predicate is treated as false on the target), inside
//! an item nested in the pinned block, or inside an `if false` / `while
//! false` branch does **not** satisfy a pin. Brace depth scopes each dead
//! region to its matching close, so live code after it is still seen.

#[cfg(test)]
pub(crate) mod tests {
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
    pub(crate) fn projection(source: &str) -> String {
        let mut normalizer = CodeNormalizer::default();
        source
            .lines()
            .map(|line| normalizer.strip(line))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Read a shipped source file through the projection. Tries the kernel
    /// checkout root first, then the vendored/sibling userland root (D-56).
    pub(crate) fn code(relative: &str) -> String {
        let root = repo_root();
        let text = std::fs::read_to_string(root.join(relative))
            .or_else(|_| {
                let uroot = crate::lane_common::userland_root(&root)?;
                std::fs::read_to_string(uroot.join(relative)).map_err(|e| e.to_string())
            })
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"));
        projection(&text)
    }

    pub(crate) fn index_of(haystack: impl AsRef<str>, needle: &str, label: &str) -> usize {
        haystack
            .as_ref()
            .find(needle)
            .unwrap_or_else(|| panic!("{label}: missing `{needle}`"))
    }

    /// The brace-delimited body of the first block after `anchor`, matched on
    /// the sanitized text (a brace inside a comment or a literal cannot close
    /// it). Used instead of "the rest of the file", which silently widens a
    /// pin when a later function is appended (layer-B F2, low half).
    pub(crate) fn block_after<'a>(source: &'a str, anchor: &str, label: &str) -> &'a str {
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

    // --- the live-code filter (R1): `ual6_pins`' cfg-gate + depth rules -----

    /// A statically-dead region inside a pinned block. It starts at `base`,
    /// the brace depth of the live code around it, and ends when its own
    /// block closes or its statement terminates.
    struct DeadRegion {
        base: i64,
        open_seen: bool,
    }

    fn paren_delta(line: &str) -> i64 {
        let opens = line.matches(['(', '[']).count() as i64;
        let closes = line.matches([')', ']']).count() as i64;
        opens - closes
    }

    /// Consume one line of a dead region; returns whether it is still dead
    /// after it. Brace depth scopes a block-shaped region to its matching
    /// close; a statement-shaped region (a `#[cfg]`'d `let`, a match arm)
    /// ends at its `;`/`,` once parentheses are balanced.
    fn consume_dead(
        region: &mut DeadRegion,
        line: &str,
        depth: &mut i64,
        parens: &mut i64,
    ) -> bool {
        let opens = line.matches('{').count() as i64;
        let closes = line.matches('}').count() as i64;
        if region.open_seen || opens > 0 {
            region.open_seen = true;
            *depth += opens - closes;
            *depth > region.base
        } else {
            *parens += paren_delta(line);
            *parens > 0 || !(line.contains(';') || line.trim_end().ends_with(','))
        }
    }

    /// Whether a sanitized line starts a nested item (`fn`, `mod`, `impl`,
    /// ...), after any visibility or qualifier. `ual6_pins` rejects arms
    /// nested in a decoy `match`; the f15 analogue is an item nested inside
    /// the pinned block, whose body is not active code.
    fn item_opener(line: &str) -> bool {
        let mut rest = line.trim_start();
        loop {
            let (word, tail) = match rest.split_once(char::is_whitespace) {
                Some((word, tail)) => (word, tail.trim_start()),
                None => (rest, ""),
            };
            match word {
                "pub" => {
                    rest = tail;
                    if rest.starts_with('(') {
                        let Some(close) = rest.find(')') else {
                            return false;
                        };
                        rest = rest[close + 1..].trim_start();
                    }
                }
                "unsafe" | "async" | "default" => rest = tail,
                "extern" => {
                    rest = tail;
                    if let Some(abi) = rest.strip_prefix('"') {
                        let Some(close) = abi.find('"') else {
                            return false;
                        };
                        rest = abi[close + 1..].trim_start();
                    }
                }
                "fn" | "mod" | "impl" | "trait" | "struct" | "enum" | "union" | "type"
                | "static" | "const" => return true,
                word if word.trim_end_matches('!') == "macro_rules" => return true,
                _ => return false,
            }
            if rest.is_empty() {
                return false;
            }
        }
    }

    /// Whether a sanitized line opens a statically-dead branch.
    fn dead_branch(line: &str) -> bool {
        ["if false", "while false"].iter().any(|prefix| {
            line.strip_prefix(prefix).is_some_and(|rest| {
                rest.is_empty()
                    || rest.starts_with(|character: char| {
                        character == '{' || character == '&' || character.is_whitespace()
                    })
            })
        })
    }

    /// The live subset of a brace-delimited body. Ported from `ual6_pins`:
    /// a line under a `#[cfg(...)]` attribute is non-live (fail-closed: every
    /// predicate is treated as false on the target, x86_64-unknown-none), and
    /// so is the body of an item nested in the block or of an `if false` /
    /// `while false` branch. Brace depth scopes each dead region to its
    /// matching close, so live code after it is kept.
    fn live(body: &str) -> String {
        let mut output = String::new();
        let mut depth: i64 = 0;
        let mut parens: i64 = 0;
        let mut dead: Option<DeadRegion> = None;
        let mut cfg_pending = false;
        for line in body.lines() {
            let trimmed = line.trim_start();
            if let Some(mut region) = dead.take() {
                if consume_dead(&mut region, line, &mut depth, &mut parens) {
                    dead = Some(region);
                }
                continue;
            }
            if cfg_pending {
                if trimmed.starts_with("#[") || trimmed.starts_with("#![") {
                    continue;
                }
                cfg_pending = false;
                let mut region = DeadRegion {
                    base: depth,
                    open_seen: false,
                };
                if consume_dead(&mut region, line, &mut depth, &mut parens) {
                    dead = Some(region);
                }
                continue;
            }
            if trimmed.starts_with("#[cfg") || trimmed.starts_with("#![cfg") {
                cfg_pending = true;
                continue;
            }
            if dead_branch(trimmed) || item_opener(trimmed) {
                let mut region = DeadRegion {
                    base: depth,
                    open_seen: false,
                };
                if consume_dead(&mut region, line, &mut depth, &mut parens) {
                    dead = Some(region);
                }
                continue;
            }
            output.push_str(line);
            output.push('\n');
            depth += line.matches('{').count() as i64 - line.matches('}').count() as i64;
            parens += paren_delta(line);
        }
        output
    }

    /// [`block_after`] narrowed to active code: the ported `ual6_pins`
    /// contract (R1). A needle that only exists inside a cfg'd-out item, an
    /// item nested in the block, or a dead branch cannot satisfy a pin.
    pub(crate) fn live_block_after(source: &str, anchor: &str, label: &str) -> String {
        live(block_after(source, anchor, label))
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

    /// R1: a needle that only exists in dead code nested inside the pinned
    /// block must not satisfy a pin. The three spoof classes are the finding's
    /// (a nested `fn`, an `if false` branch, a `#[cfg(any())]` item); the
    /// positive control proves the same scan still sees a live yield.
    #[test]
    fn nested_dead_code_cannot_satisfy_a_park_pin() {
        let loop_body = |body: &str| {
            let source = projection(&format!(
                "pub fn run(child: u32) -> ! {{\n    loop {{\n{body}\n    }}\n}}"
            ));
            let run = live_block_after(&source, "pub fn run(child:", "spoof run");
            live_block_after(&run, "loop {", "spoof loop")
        };
        assert!(
            loop_body("        let _ = sys::yield_now();").contains("sys::yield_now()"),
            "the live yield must still satisfy the pin"
        );
        for dead in [
            "        fn parked() {\n            let _ = sys::yield_now();\n        }",
            "        if false {\n            let _ = sys::yield_now();\n        }",
            "        #[cfg(any())]\n        let _ = sys::yield_now();",
        ] {
            assert!(
                !loop_body(dead).contains("sys::yield_now()"),
                "dead code satisfied the park needle: {dead:?}"
            );
        }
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
        let body = live_block_after(&syscall, "fn sys_yield(", "syscall.rs");
        assert!(body.contains("mmpolicy::yield_should_switch"));
        assert!(body.contains("super::turn::pause(now + 1, Wake::Clock)"));
        // The HLT is never taken inside the scheduler's IrqGuard: the park
        // call site must be in `sys_yield`, not in `schedule`.
        let sched = code("kernel/src/userland/sched.rs");
        let schedule = live_block_after(&sched, "pub fn schedule(", "sched.rs");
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
        let body = live_block_after(&syscall, "fn sys_yield(", "syscall.rs");
        assert!(
            body.contains("let switched = next != frame;"),
            "the park decision must be derived from the scheduler's own outcome"
        );
        let gate = index_of(&body, "mmpolicy::yield_should_switch(", "sys_yield");
        let switch = index_of(&body, "yield_current(", "sys_yield");
        assert!(
            gate < switch,
            "the coalescing decision must gate the switch, not follow it"
        );
        let policy = index_of(&body, "mmpolicy::may_park_yield(", "sys_yield");
        let park = index_of(&body, "turn::pause(", "sys_yield");
        assert!(
            policy < park,
            "the park must be gated by the policy, never taken directly"
        );
        // The guard must be **exactly** the policy call: `if switched ||
        // may_park_yield(switched)` would re-open the violation while keeping
        // the symbol present.
        let guard = index_of(&body, "if mmpolicy::may_park_yield(", "sys_yield");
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
        let body = live_block_after(&usb, "fn poll_interrupt_async(", "usb.rs");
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
        let refusal = live_block_after(&usb, "if !accepted {", "usb.rs pointer drop");
        assert!(
            refusal.contains("serial_println!"),
            "a refused USB pointer report must print one diagnostic"
        );
        let mouse = code("kernel/src/mouse.rs");
        let dropped = live_block_after(&mouse, "pub fn dropped_packets(", "mouse.rs");
        assert!(
            !dropped.contains("AVAILABLE"),
            "dropped_packets must report the USB source too, not be PS/2-gated"
        );
        let inject = live_block_after(&mouse, "pub(crate) fn inject_event(", "mouse.rs");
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

    /// §7-1 / layer-B F1: a program in a tab polls its inbox, and must park every
    /// iteration. Its only park is `sys_yield`; without it the program polls at
    /// full speed, which starves the rest and brings the fan back (D-49).
    #[test]
    fn a_program_in_a_tab_parks_each_iteration() {
        let app = code("user/app/src/runtime.rs");
        let serve = &app[index_of(&app, "let mut pane = match opened", "runtime.rs")..];
        let turn = live_block_after(serve, "    loop {", "runtime.rs loop");
        assert!(turn.contains("inbox.next(sys::ipc_recv)"));
        assert!(
            turn.contains("sys::yield_now()"),
            "a loop without the coalescing yield spins at full speed"
        );
    }

    /// §7-1 / layer-B F1 (the desktop's half): each turn waits on the parking
    /// event service with a **positive** deadline, and lets the programs run.
    /// With 0 ms the wait is a poll, not a park.
    #[test]
    fn the_desktop_waits_on_the_event_service_then_yields() {
        let desktop = code("user/desktop/src/main.rs");
        let event = live_block_after(&desktop, "fn event(&mut self)", "desktop event");
        assert!(event.contains("sys::gfx_wait_event(&mut record, INPUT_WAIT_MS)"));
        assert!(event.contains("EventRecord::from_bytes"));
        let wait = index_of(&desktop, "const INPUT_WAIT_MS: u64 = ", "desktop main.rs");
        let wait = &desktop[wait + "const INPUT_WAIT_MS: u64 = ".len()..];
        let wait: u64 = wait[..wait.find(';').expect("the constant ends")]
            .parse()
            .expect("a literal");
        assert!(wait > 0, "0 ms is a poll, not a park");
        let turn = live_block_after(&desktop, "fn turn(&mut self)", "desktop turn");
        let waited = index_of(&turn, "self.event()", "desktop turn");
        assert!(waited < index_of(&turn, "sys::yield_now()", "desktop turn"));
    }

    // --- increment 3: the pointer path --------------------------------------

    /// Increment 3: the desktop branch initialises the pointer before the
    /// ring-3 handoff, and the event pump polls the USB pointer into the
    /// compositor's motion-only API.
    #[test]
    fn the_desktop_initialises_the_pointer_and_the_pump_feeds_the_cursor() {
        let main = code("kernel/src/main.rs");
        let branch = live_block_after(&main, "    if desktop {", "main.rs desktop branch");
        let mouse = index_of(&branch, "mouse::init()", "desktop branch");
        let boot = index_of(&branch, "crate::userland::boot_proof(", "desktop branch");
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

    /// The USB pointer is fail-soft: the driver's repeated runtime failures latch
    /// the pipe dead and must not halt, and a pointer probe failure is logged.
    #[test]
    fn the_usb_pointer_degrades_instead_of_halting() {
        let usb = code("kernel/src/usb.rs");
        let body = live_block_after(&usb, "pub fn poll_pointer(", "usb.rs");
        assert!(
            !body.contains("halt()") && !body.contains("fatal("),
            "a pointer runtime failure must latch the pipe dead, never halt"
        );
        assert!(body.contains("note_failure()"));
        let note = live_block_after(&usb, "fn note_failure(", "usb.rs");
        assert!(
            note.contains("self.failures += 1;")
                && note.contains("self.dead = self.failures >= MAX_FAILURES;"),
            "a device that keeps failing must be given up"
        );
    }

    /// A system call that waits for the network sleeps with the timer on, so
    /// its deadline passes; and the timer keeps off the stack meanwhile.
    #[test]
    fn network_waits_in_system_calls_keep_the_clock_running() {
        let netstack = code("kernel/src/netstack.rs");
        let wait = live_block_after(&netstack, "fn wait_for_network(", "netstack.rs");
        let hold = index_of(&wait, "WAITING.store(true", "wait_for_network");
        let sleep = index_of(&wait, "idle_syscall()", "wait_for_network");
        let release = index_of(&wait, "WAITING.store(false", "wait_for_network");
        assert!(hold < sleep && sleep < release);

        let resolve = live_block_after(&netstack, "pub fn resolve(", "netstack.rs");
        assert!(resolve.contains("wait_for_network("));
        for (path, waits) in [("kernel/src/tls.rs", 4), ("kernel/src/userland/net.rs", 1)] {
            assert!(
                code(path).matches("wait_for_network(&mut idle)").count() >= waits,
                "{path}: a network wait lost its sleep"
            );
        }

        // Data moves or it does not: only a connection is waited for.
        for path in [
            "kernel/src/userland/net.rs",
            "kernel/src/userland/socket.rs",
        ] {
            let source = code(path);
            for call in ["fn sys_send(", "fn sys_recv("] {
                let body = live_block_after(&source, call, path);
                assert!(!body.contains("wait_for_network("), "{path}: {call} waits");
            }
        }
        let net = code("kernel/src/userland/net.rs");
        for call in ["fn sys_send(", "fn sys_recv("] {
            assert!(live_block_after(&net, call, "net.rs").contains("on_session(index,"));
        }
        // The only way to a session, and the pointer to all of them stays there.
        assert!(live_block_after(&net, "fn on_session<", "net.rs").contains("tls::at_once("));
        assert_eq!(net.matches(".connection()").count(), 1);

        let services = code("kernel/src/services.rs");
        let tick = live_block_after(&services, "pub fn tick_timer(", "services.rs");
        let guard = block_after(&tick, "netstack::in_use()", "tick_timer");
        assert!(guard.contains("return;"));
    }

    /// Nobody hears the request of a machine without a cable, so it is sent when
    /// there is one: every use that needs an address looks again.
    #[test]
    fn a_late_cable_still_gets_an_address() {
        let netstack = code("kernel/src/netstack.rs");
        let online = live_block_after(&netstack, "pub fn online(&mut self)", "netstack.rs");
        let link = index_of(&online, "if self.dev.has_link()", "online");
        let no_link = index_of(&online, "return false;", "online");
        let ask = index_of(&online, "self.acquire_lease()", "online");
        assert!(link < no_link && no_link < ask);
    }

    /// The timer may hand the fan back, but never in the middle of a change.
    #[test]
    fn a_manual_fan_is_watched_and_never_half_set() {
        let thermal = code("kernel/src/thermal.rs");
        for change in ["pub fn set_fan_target_rpm(", "pub fn fan_set_auto("] {
            assert!(
                live_block_after(&thermal, change, "thermal.rs")
                    .contains("let _busy = SmcBusy::new();")
            );
        }
        let tick = live_block_after(&thermal, "fn on_tick(", "thermal.rs");
        assert!(tick.contains("SMC_BUSY.load(") && tick.contains("restore_auto();"));
        let pit = code("kernel/src/pit.rs");
        assert!(pit.contains("thermal::on_tick("), "nobody watches the fan");
    }

    /// Findings of the 2026-12-24 kernel audit that no host test can run.
    #[test]
    fn audit_fixes_stay_in_place() {
        let fs = code("kernel/src/userland/fs.rs");
        assert!(
            fs.contains("flags: u64,"),
            "eight bits cannot hold O_APPEND"
        );

        let socket = code("kernel/src/userland/socket.rs");
        let bind = live_block_after(&socket, "fn sys_bind(", "socket.rs");
        let owned = index_of(&bind, "!crate::sshd::may_bind(pid, port)", "sys_bind");
        let take = index_of(&bind, "programs.bind(", "sys_bind");
        assert!(
            owned < take && bind[owned..take].contains("return EPERM"),
            "a program must not take the SSH service's port"
        );

        let windows = code("kernel/src/userland/gfx_window.rs");
        let prune = live_block_after(&windows, "fn prune_dead_windows(", "gfx_window.rs");
        assert!(
            prune.contains("validate_window_surface(user).is_err()"),
            "a window without pixels must not block every other present"
        );
    }

    /// D-44 / layer-B F3: `pointer_move` is **motion-only**. The ring-3 pump
    /// reaches the compositor only through it, so a silent focus/raise on
    /// motion (MUT-L) would be a product defect no host test could see. The
    /// focus/raise path (`raise_and_focus`, reached from `handle_mouse`) is
    /// the desktop/WM input path, never the ring-3 one.
    ///
    /// D-53 widened the repaint request: motion sets `cursor_moved` instead of
    /// `dirty`, so the pump can flush **only** the pointer's rectangles. The
    /// pin follows the flag, not the old spelling.
    #[test]
    fn pointer_move_is_motion_only() {
        let compositor = code("kernel/src/gfx/compositor.rs");
        let body = live_block_after(&compositor, "pub fn pointer_move(", "compositor.rs");
        for forbidden in ["raise_and_focus", "focused", "dragging", "self.order"] {
            assert!(
                !body.contains(forbidden),
                "pointer_move must stay motion-only (D-44 §7-2): found {forbidden:?}"
            );
        }
        let follow = live_block_after(&compositor, "fn follow_pointer(", "compositor.rs");
        assert!(
            body.contains("POINTER_MOVED.store(true")
                && follow.contains("POINTER_MOVED.swap(false")
                && follow.contains("self.cursor_moved = true"),
            "a motion must still request the pointer repaint (D-53: the flag the \
             cursor-only present consumes)"
        );
    }
}

// --- packet 47: the appletouch trackpad -------------------------------------
//
// The parser is host-tested in `usbwire` (the captured prefixes and the
// synthetic arithmetic); the real motion proof is the operator's hardware
// gate. These pins guard the **wiring** the host cannot execute: the new
// control-WRITE primitive's completeness (§8 F1), the role-based length
// validation (§8 F2), and the If-0 isolation (§8 F3) — plus a negative
// control proving the projection cannot be satisfied by a comment or a
// literal, which is the whole point of inspecting source.

#[cfg(test)]
mod appletouch_pins {
    use super::tests::{code, index_of, live_block_after, projection};

    /// §8 F1: the control-WRITE primitive is a complete data-stage transfer —
    /// SETUP, an OUT data stage starting at DATA1 and alternating, a status IN
    /// — staged in the calling pipe's own arena, bounded by `DATA_BUF_LEN`,
    /// retried a bounded number of times, and a stall is never retried.
    #[test]
    fn control_write_is_the_complete_bounded_data_stage_primitive() {
        let usb = code("kernel/src/usb.rs");
        let body = live_block_after(&usb, "fn control_write(", "usb.rs");
        assert!(
            body.contains("PID_OUT"),
            "the data stage must be an OUT chain (control_out alone has no data stage)"
        );
        assert!(
            body.contains("(n - 1).is_multiple_of(2)"),
            "the data stage must start at DATA1 and alternate per TD"
        );
        assert!(body.contains("PID_IN"), "the status stage is IN");
        assert!(
            body.contains("self.data_phys()"),
            "the data must be staged in this pipe's own arena, never the keyboard's"
        );
        assert!(
            body.contains("DATA_BUF_LEN"),
            "the data stage must be bounded"
        );
        assert!(
            body.contains("CONTROL_WRITE_ATTEMPTS"),
            "retries must be bounded (fail-soft, never a spin)"
        );
        assert!(
            body.contains("TD_STALL"),
            "a definitive stall must not be retried"
        );

        // Negative control: the same needles inside comments and literals.
        let spoof = r#"
            fn control_write(pkt: &[u8; 8], data: &[u8]) -> Result<(), &'static str> {
                /* PID_OUT PID_IN self.data_phys() DATA_BUF_LEN CONTROL_WRITE_ATTEMPTS TD_STALL */
                let _ = "PID_OUT (n - 1).is_multiple_of(2)";
                Ok(())
            }
        "#;
        let projected = projection(spoof);
        let spoofed = live_block_after(&projected, "fn control_write(", "spoof");
        for needle in [
            "PID_OUT",
            "PID_IN",
            "self.data_phys()",
            "DATA_BUF_LEN",
            "CONTROL_WRITE_ATTEMPTS",
            "TD_STALL",
            "(n - 1).is_multiple_of(2)",
        ] {
            assert!(
                !spoofed.contains(needle),
                "a comment or literal satisfied `{needle}`: {spoofed:?}"
            );
        }
    }

    /// §0(b): the init is the capture's sequence — GET 0xa1/0x01 and SET
    /// 0x21/0x09 of the 0x0300 feature report, index **0** (not the interface
    /// number), 8 bytes, byte 0 forced to the vendor value — and the read must
    /// return exactly 8 bytes.
    #[test]
    fn the_init_is_the_captured_get_set_0x0300_sequence() {
        let usb = code("kernel/src/usb.rs");
        let body = live_block_after(&usb, "fn geyser_init(", "usb.rs");
        assert!(
            body.contains("0xA1") && body.contains("0x01"),
            "GET_REPORT bmRequestType 0xa1 / bRequest 0x01"
        );
        assert!(
            body.contains("0x21") && body.contains("0x09"),
            "SET_REPORT bmRequestType 0x21 / bRequest 0x09"
        );
        assert!(
            body.contains("GEYSER_MODE_VALUE") && body.contains("GEYSER_MODE_INDEX"),
            "wValue 0x0300 / wIndex 0 must come from the captured constants"
        );
        assert!(
            body.contains("GEYSER_MODE_VENDOR_VALUE"),
            "byte 0 must be forced to the vendor value before the write-back"
        );
        assert!(
            body.contains("got != 8"),
            "a short mode read is a failure, not a zero-extended write"
        );
        let read = index_of(&body, "self.control_in(", "geyser_init");
        let write = index_of(&body, "self.control_write(", "geyser_init");
        assert!(read < write, "the read must precede the write-back");
    }

    /// §8 F2: every pipe declares its own expected report length, and a
    /// mismatched trackpad report is **dropped with a diagnostic, never
    /// parsed** (the pipe keeps running; the boot roles keep their old
    /// dead-latch behaviour).
    #[test]
    fn every_role_validates_its_own_report_length() {
        let usb = code("kernel/src/usb.rs");
        let body = live_block_after(&usb, "fn finish_interrupt(", "usb.rs");
        assert!(body.contains("Role::Keyboard") && body.contains("usbwire::BOOT_REPORT_LEN"));
        assert!(body.contains("usbwire::BOOT_MOUSE_REPORT_LEN"));
        assert!(
            body.contains("Role::Trackpad") && body.contains("usbwire::geyser::DATALEN"),
            "the trackpad's expected length is the geyser report, not a boot report"
        );
        let mismatch = index_of(
            &body,
            "if got != usbwire::geyser::DATALEN",
            "finish_interrupt",
        );
        let after = &body[mismatch..];
        let close = after
            .find('}')
            .expect("the mismatch branch must be a block");
        assert!(
            after[..close].contains("return Ok(None)"),
            "a mismatched trackpad report must be dropped (Ok(None)), not parsed or fatal"
        );
        assert!(
            after[..close].contains("serial"),
            "the drop must carry one diagnostic"
        );
    }

    /// §8 F3 / §2-6: the keyboard route never touches the geyser decoder, and
    /// the trackpad arm never reuses the boot-mouse parser.
    #[test]
    fn the_keyboard_route_is_isolated_from_the_trackpad_decoder() {
        let usb = code("kernel/src/usb.rs");
        let pump = live_block_after(&usb, "fn handle(", "usb.rs");
        let keyboard = index_of(&pump, "Report::Keyboard(raw) =>", "handle");
        let trackpad = index_of(&pump, "Report::Trackpad(raw) =>", "handle");
        assert!(
            keyboard < trackpad,
            "the keyboard arm must be the first dispatch arm"
        );
        assert!(
            !pump[keyboard..trackpad].contains("geyser"),
            "the keyboard arm must not reach the geyser decoder"
        );
        assert!(
            pump[trackpad..].contains("self.geyser.report("),
            "the trackpad arm must call the geyser parser"
        );
        assert!(
            !pump[trackpad..].contains("parse_boot_mouse"),
            "the geyser report is not a boot mouse report"
        );
    }

    /// §8 F3: the composite claims **interface 1 only**, on a pipe of its own,
    /// and the init runs before any interrupt TD exists on that pipe. If 0 (the
    /// keyboard) and If 2 (consumer) stay unclaimed: the claim is the single
    /// `find_geyser_trackpad(cfg, GEYSER_INTERFACE)` call with that constant 1.
    #[test]
    fn the_composite_claims_interface_1_only_on_its_own_pipe() {
        let usb = code("kernel/src/usb.rs");
        assert!(
            usb.contains("const GEYSER_INTERFACE: u8 = 1;"),
            "the claimed interface is the composite's interface 1"
        );
        assert_eq!(
            usb.matches("find_geyser_trackpad(").count(),
            1,
            "exactly one claim site: a second call could request another interface"
        );
        assert!(
            usb.contains("usbwire::find_geyser_trackpad(&cfg[..total], GEYSER_INTERFACE)"),
            "the claim must pass the pinned interface number"
        );

        let claim = live_block_after(&usb, "fn claim_trackpad(", "usb.rs");
        // The init's *result* must decide: a `match pipe.geyser_init()` whose
        // success arm returns the pipe and whose failure arm returns `None`.
        // A present-but-ignored call (`if false { pipe.geyser_init(); }`) must
        // not satisfy the pin, so the shape is asserted, not just the token.
        let init = index_of(&claim, "match pipe.geyser_init() {", "claim_trackpad");
        assert!(
            !claim.contains("poll_interrupt") && !claim.contains("arm_interrupt"),
            "the init must run before any interrupt TD exists on the trackpad pipe"
        );
        for copied in [
            "pipe.addr = addr",
            "pipe.maxpkt0 = maxpkt0",
            "pipe.low_speed = low_speed",
        ] {
            assert!(
                claim.contains(copied),
                "the trackpad pipe must inherit the keyboard pipe's addressed bus state: {copied}"
            );
        }
        // The marker's name is a string literal, which the projection blanks by
        // design; the success arm must print, and the raw-source check below
        // proves no lane expects it.
        let failed = index_of(&claim, "Err(why) =>", "claim_trackpad");
        assert!(
            claim[init..failed].contains("serial_println!"),
            "a claimed trackpad prints its own additive marker line"
        );
        assert!(
            claim[init..failed].contains("Some(pipe)"),
            "the success arm must return the claimed pipe"
        );
        assert!(
            claim[failed..].contains("None"),
            "an init failure must return no pipe (fail-soft)"
        );
        assert_eq!(
            claim.matches("Some(pipe)").count(),
            1,
            "the pipe must be returned from exactly one place: the init success"
        );
        assert!(
            !usb.contains("configure_interface(kbd, boot.config_value, GEYSER_INTERFACE)"),
            "no SET_IDLE/SET_PROTOCOL may target interface 1"
        );

        // The claim's QEMU neutrality: no lane may expect the new marker.
        // Raw source, not the projection: the lanes' marker lists are string
        // literals and the projection blanks literal bodies.
        for lane in [
            "xtask/src/lane_smoke.rs",
            "xtask/src/desktop.rs",
            "xtask/src/desktop/remote.rs",
            "xtask/src/lane_install.rs",
            "xtask/src/lane_ssh.rs",
            "xtask/src/lane_user.rs",
        ] {
            let source = std::fs::read_to_string(crate::repo_root().join(lane))
                .unwrap_or_else(|error| panic!("cannot read {lane}: {error}"));
            assert!(
                !source.contains("USB_TRACKPAD"),
                "{lane} must stay untouched (QEMU has no 05ac:021b)"
            );
        }
    }

    /// §8 F1 / F3(b): the downstream-write primitive is reachable **only**
    /// from the bring-up init, which runs before any interrupt TD exists on
    /// the pointer pipe (ARENA_DATA is shared with in-flight TD DMA, so a
    /// control write during runtime polling could clobber a live report).
    /// §3 also requires the claim and the cursor to be remotely observable:
    /// `usbdebug` reports the trackpad counters and the compositor's cursor,
    /// so "not claimed" is distinguishable from "parser produced no motion".
    #[test]
    fn the_write_primitive_is_bring_up_only_and_the_claim_is_observable() {
        let usb = code("kernel/src/usb.rs");
        assert_eq!(
            usb.matches("self.control_write(").count(),
            1,
            "exactly one call site: the geyser init"
        );
        assert_eq!(
            usb.matches("pipe.geyser_init()").count(),
            1,
            "exactly one init call site: the composite claim"
        );
        let bring_up = live_block_after(&usb, "fn bring_up(", "usb.rs");
        let scan = live_block_after(&usb, "fn scan_ports(", "usb.rs");
        assert!(
            bring_up.contains("scan_ports(") && scan.contains("claim_trackpad("),
            "the claim (and its init) runs inside bring_up"
        );
        // The definition and that one call.
        assert_eq!(usb.matches("scan_ports(").count(), 2);
        assert_eq!(usb.matches("claim_trackpad(").count(), 2);
        // What runs with the system up never waits for a device.
        let hotplug = code("kernel/src/usb/hotplug.rs");
        for waits in [
            "scan_ports(",
            "claim_trackpad(",
            "claim_consumer(",
            "geyser_init(",
            "control_write(",
            "control_in(",
            "control_out(",
            "run_specs(",
            "wait_ticks(",
            "stop_controller(",
            "poll_interrupt_sync(",
        ] {
            assert!(!hotplug.contains(waits), "{waits} waits for the device");
        }
        let pump = live_block_after(&usb, "fn pump(", "usb.rs");
        assert!(
            !pump.contains("control_write") && !pump.contains("geyser_init"),
            "the runtime poll must never issue a control write or re-init"
        );
        assert!(
            usb.contains("TRACKPAD_STATS.reports = TRACKPAD_STATS.reports.saturating_add(1)"),
            "completed trackpad transfers must be counted for usbdebug"
        );
        assert!(
            usb.contains("TRACKPAD_STATS.events = TRACKPAD_STATS.events.saturating_add(1)"),
            "emitted pointer events must be counted for usbdebug"
        );
        assert!(
            usb.contains("crate::logdisk::log(0xF7, b"),
            "the claim marker must land in the persistent log too"
        );

        let channel = code("kernel/src/sshd/exec.rs");
        assert!(
            channel.contains("crate::usb::trackpad_debug()"),
            "usbdebug must expose the claim counters remotely"
        );
        assert!(
            channel.contains("compositor.cursor()"),
            "usbdebug must expose the live cursor so a PPM diff is mechanical"
        );
    }

    /// Critic F2: the parser evaluates each axis with Linux's own shape —
    /// `(0, ATP_XSENSORS)` and `(ATP_XSENSORS, ATP_YSENSORS)`, the array
    /// maxima 26/16 (`appletouch.c:714-717`) — not the live 20/10. The
    /// equivalence is host-pinned in `usbwire`; this pin keeps the call shape
    /// from drifting back to the live counts.
    #[test]
    fn the_parser_uses_the_linux_array_maxima_call_shape() {
        let geyser = code("usbwire/src/geyser.rs");
        assert!(
            geyser.contains("self.calculate_abs(0, XSENSORS, XFACT)"),
            "the X axis is passed the array maximum, as Linux does"
        );
        assert!(
            geyser.contains("self.calculate_abs(XSENSORS, YSENSORS, YFACT)"),
            "the Y axis starts at XSENSORS and spans YSENSORS"
        );
        assert!(
            !geyser.contains("calculate_abs(0, LIVE_XSENSORS, XFACT)")
                || geyser.contains("fn linuxs_26_16_counts_equal_the_live_20_10_counts"),
            "the live-count call may only survive in the equivalence test"
        );
    }

    /// The finder requires the `atp_table` protocol (2) and **exactly** the
    /// 64-byte report — the boot-mouse bound (1..=64) must not be reused for
    /// the trackpad, and the protocol-0 face must not be accepted (critic F1:
    /// `ATP_DEVICE` matches `bInterfaceProtocol = 0x02`, `appletouch.c:96-105`).
    #[test]
    fn the_finder_requires_the_atp_protocol_and_the_exact_64_byte_endpoint() {
        let lib = code("usbwire/src/lib.rs");
        assert!(
            lib.contains("self.protocol == 2 && self.number == number"),
            "the geyser interface is protocol 2 (the face atp_table claims), selected by number"
        );
        assert!(
            !lib.contains("self.protocol == 0 && self.number == number"),
            "a protocol-0 interface is not the trackpad (the D-51 failure mode)"
        );
        let finish = live_block_after(&lib, "fn finish_geyser(", "usbwire");
        assert!(
            finish.contains("crate::geyser::DATALEN as u16"),
            "wMaxPacketSize must equal the geyser report length exactly"
        );
        assert!(
            !finish.contains("max_packet_size > 64"),
            "the boot-mouse 1..=64 bound must not replace the exact-64 check"
        );
    }

    /// §4-3: no new syscall, no installer path, and a parser that stays 100%
    /// safe (the crate is `forbid(unsafe_code)`; this pins the intent even if
    /// the crate attribute were ever loosened).
    #[test]
    fn the_slice_adds_no_syscall_and_no_installer_path() {
        let usb = code("kernel/src/usb.rs");
        for forbidden in ["install::", "ata::", "ahci::", "NR_"] {
            assert!(
                !usb.contains(forbidden),
                "the trackpad slice must not touch {forbidden}"
            );
        }
        let geyser = code("usbwire/src/geyser.rs");
        assert!(
            !geyser.contains("unsafe"),
            "the geyser parser must stay 100% safe code"
        );
    }
}
