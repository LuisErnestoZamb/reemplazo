//! Host-side source projections for the hardware-automation slice (packet 46).
//!
//! The kernel is never host-tested (D-11), so — like `f15_pins`/`ual6_pins` —
//! these tests inspect the shipped source. They pin **where** the fragile
//! wiring lives (the pump's placement, the arm authorization boundary, the
//! soft-TX window, the additive lease), not that QEMU or silicon behaves.
//! The real gate is `cargo xtask smoke-ssh` / `cargo xtask tabshell` and the
//! operator's hardware session.
//!
//! The projection is comment- and literal-aware (the `ual6_pins` sanitizer
//! contract): a comment or a string can never satisfy a needle and no needle
//! matches across two physical lines.

#[cfg(test)]
mod tests {
    use crate::repo_root;
    use std::path::Path;

    // --- the sanitizer (ported from `f15_pins`/`ual6_pins`) -----------------

    #[derive(Default)]
    struct CodeNormalizer {
        block_comment_depth: usize,
        in_string: bool,
        raw_string_hashes: Option<usize>,
    }

    fn blank(output: &mut String, literal: &str) {
        output.extend(literal.chars().map(|_| ' '));
    }

    fn next_char_len(text: &str, index: usize) -> usize {
        text[index..]
            .chars()
            .next()
            .expect("index inside the line")
            .len_utf8()
    }

    fn raw_prefix(text: &str, start: usize) -> Option<(usize, usize)> {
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

    fn raw_end(text: &str, mut index: usize, hashes: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        while index < bytes.len() {
            if bytes[index] == b'"' {
                let end = index + 1 + hashes;
                if end <= bytes.len() && bytes[index + 1..end].iter().all(|b| *b == b'#') {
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
                    if let Some(end) = raw_end(line, index, hashes) {
                        let close = end - 1 - hashes;
                        blank(&mut output, &line[index..close]);
                        output.push_str(&line[close..end]);
                        index = end;
                        self.raw_string_hashes = None;
                    } else {
                        blank(&mut output, &line[index..]);
                        index = bytes.len();
                    }
                    continue;
                }
                if self.in_string {
                    if let Some(end) = quoted_end(line, index, b'"') {
                        blank(&mut output, &line[index..end - 1]);
                        output.push('"');
                        index = end;
                        self.in_string = false;
                    } else {
                        blank(&mut output, &line[index..]);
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
                if let Some((content, hashes)) = raw_prefix(line, index) {
                    output.push_str(&line[index..content]);
                    index = content;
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
                    blank(&mut output, &line[index + 1..end - 1]);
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

    fn projection(source: &str) -> String {
        let mut normalizer = CodeNormalizer::default();
        source
            .lines()
            .map(|line| normalizer.strip(line))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn code(relative: &str) -> String {
        let text = std::fs::read_to_string(repo_root().join(relative))
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"));
        projection(&text)
    }

    /// The unprojected source: used only for **string contents** (markers),
    /// where the projection deliberately blanks the body. A needle that
    /// includes both code and its literal cannot be satisfied by a comment.
    fn raw(relative: &str) -> String {
        std::fs::read_to_string(repo_root().join(relative))
            .unwrap_or_else(|error| panic!("cannot read {relative}: {error}"))
    }

    fn index_of(haystack: &str, needle: &str, label: &str) -> usize {
        haystack
            .find(needle)
            .unwrap_or_else(|| panic!("{label}: missing `{needle}`"))
    }

    /// The brace-delimited body of the first block after `anchor`, on the
    /// projected text (comments/strings cannot close it).
    fn block_after<'a>(source: &'a str, anchor: &str, label: &str) -> &'a str {
        let at = index_of(source, anchor, label);
        let anchor = anchor.trim_end();
        let after = &source[at + anchor.len()..];
        let body = if anchor.ends_with('{') {
            after
        } else {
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

    /// Every `kernel/src/**/*.rs` file through the projection.
    fn kernel_sources() -> Vec<(String, String)> {
        fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap_or_else(|error| panic!("cannot list {}: {error}", dir.display()))
                .map(|entry| entry.expect("kernel source entry").path())
                .collect();
            entries.sort();
            for path in entries {
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let text = std::fs::read_to_string(&path)
                        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
                    let name = path
                        .strip_prefix(repo_root())
                        .expect("kernel source under the repo root")
                        .display()
                        .to_string();
                    out.push((name, projection(&text)));
                }
            }
        }
        let mut out = Vec::new();
        walk(&repo_root().join("kernel/src"), &mut out);
        out
    }

    // --- negative control ---------------------------------------------------

    /// Comments and literals cannot satisfy a needle; the body of a real
    /// function still can.
    #[test]
    fn projection_ignores_comments_and_literals() {
        let source = "// crate::services::tick();\n/* fn a() { services::tick() } */\nlet s = \"x\";\nfn real() { crate::services::tick(); }\n";
        let projected = projection(source);
        assert_eq!(
            projected.matches("crate::services::tick()").count(),
            1,
            "only the real call survives the projection"
        );
    }

    // --- increment 2: the branch order and the pump placement ---------------

    /// A boot carrying both flags must reach the **tabshell** branch (the
    /// shell owns the pump); the `sshd`-only hwtest branch is excluded by
    /// `&& !tabshell`. The combined arming happens *before* `boot_proof`.
    #[test]
    fn tabshell_wins_over_hwtest_and_arms_before_ring3() {
        let main = code("kernel/src/main.rs");
        let hwtest = index_of(&main, "if let Some(len) = sshd_len", "main.rs sshd branch");
        let window = &main[hwtest..main.len().min(hwtest + 160)];
        assert!(
            window.contains("!tabshell"),
            "the sshd-only branch must be tabshell-exclusive: {window:?}"
        );
        let branch = block_after(&main, "if tabshell {", "main.rs tabshell branch");
        let arm = index_of(branch, "crate::services::arm(", "tabshell branch");
        let boot = index_of(
            branch,
            "crate::userland::boot_proof(true)",
            "tabshell branch",
        );
        assert!(
            arm < boot,
            "the combined mode must be armed before ring 3 starts"
        );
        assert!(branch.contains("module_config"));
    }

    /// Packet §8 F3, the subtle half: `services::tick()` runs **before**
    /// `yield_current` (the half-switched window) and at the very top of
    /// `sys_yield`, before the tick bookkeeping. Moving it after the switch
    /// turns this red.
    #[test]
    fn services_pump_runs_at_the_top_of_sys_yield() {
        let syscall = code("kernel/src/userland/syscall.rs");
        let body = block_after(&syscall, "fn sys_yield(", "sys_yield");
        let tick = index_of(body, "crate::services::tick()", "sys_yield");
        let switch = index_of(body, "super::sched::yield_current(", "sys_yield");
        let now = index_of(body, "let now = crate::pit::ticks()", "sys_yield");
        assert!(
            tick < switch,
            "the pump must run before yield_current installs a peer's context"
        );
        assert!(
            tick < now,
            "the pump is the first statement of sys_yield (the packet's placement)"
        );
    }

    /// The pump is the only caller of `sshd::serve_ready`; no boot branch
    /// calls it directly.
    #[test]
    fn serve_ready_is_reached_only_through_the_pump() {
        let services = code("kernel/src/services.rs");
        let tick = block_after(&services, "pub fn tick()", "services::tick");
        assert!(tick.contains("crate::sshd::serve_ready("));
        let main = code("kernel/src/main.rs");
        assert!(
            !main.contains("serve_ready("),
            "no boot branch may bypass the pump and block on a session"
        );
        let accept = code("kernel/src/sshd/accept.rs");
        assert!(accept.contains("pub(crate) fn serve_ready("));
    }

    // --- increment 3: lazy DHCP ---------------------------------------------

    /// The lazy lease appends (never `addrs.clear()`), prints exactly the
    /// combined-mode marker, and is driven once per pump tick.
    #[test]
    fn lazy_dhcp_is_additive_and_never_prints_dhcp_ok() {
        let netstack = code("kernel/src/netstack.rs");
        let step = block_after(&netstack, "pub fn lazy_dhcp_step(", "lazy_dhcp_step");
        assert!(step.contains("apply_lease_additive"));
        assert!(
            raw("kernel/src/netstack.rs").contains("serial_println!(\"TABSHELL_DHCP_OK"),
            "the combined-mode marker must be printed (and it is not DHCP_OK)"
        );
        assert!(
            !step.contains("addrs.clear()"),
            "a lease must never wipe the static address"
        );
        let apply = block_after(
            &netstack,
            "pub fn apply_lease_additive(",
            "apply_lease_additive",
        );
        assert!(apply.contains("contains(&cidr)"));
        assert!(!apply.contains("addrs.clear()"));
        let services = code("kernel/src/services.rs");
        let step = block_after(&services, "fn network_step(", "network_step");
        assert!(step.contains("stack.lazy_dhcp_step()"));
        assert!(services.contains("stack.enable_lazy_dhcp()"));
        // D-54: both pump paths (yield and IRQ0) run the same bounded step, so
        // a lease can complete while the shell is parked.
        let tick = block_after(&services, "pub fn tick()", "services::tick");
        assert!(tick.contains("network_step("));
        let timer = block_after(&services, "pub fn tick_timer(", "services::tick_timer");
        assert!(timer.contains("network_step("));
    }

    // --- increment 4: the screenshot authorization boundary & port ----------

    /// `screenshot::arm` has exactly one call site, inside `run_command`
    /// (post-auth only); the listener is never armed from a boot branch, and
    /// `screenshot_listen` is called only from the arm itself.
    #[test]
    fn screenshot_arm_lives_only_in_the_post_auth_exec() {
        let mut arm_sites = Vec::new();
        let mut listen_sites = Vec::new();
        for (name, source) in kernel_sources() {
            for (line_number, line) in source.lines().enumerate() {
                if line.contains("screenshot::arm(") {
                    arm_sites.push((name.clone(), line_number + 1));
                }
                if line.contains(".screenshot_listen(") {
                    listen_sites.push((name.clone(), line_number + 1));
                }
            }
        }
        assert_eq!(
            arm_sites.len(),
            1,
            "exactly one arm call site (the authenticated exec): {arm_sites:?}"
        );
        assert_eq!(arm_sites[0].0, "kernel/src/sshd/exec.rs");
        assert!(
            !listen_sites.is_empty()
                && listen_sites
                    .iter()
                    .all(|(name, _)| name == "kernel/src/screenshot.rs"),
            "the listener is armed only from the screenshot module: {listen_sites:?}"
        );

        let channel = code("kernel/src/sshd/channel.rs");
        let exec = code("kernel/src/sshd/exec.rs");
        let run = block_after(&exec, "fn run_command(", "run_command");
        assert!(
            run.contains("crate::screenshot::arm("),
            "the arm must live in the command handler"
        );
        // Every caller of `run_command` runs only after `USERAUTH_SUCCESS`.
        let callers: Vec<_> = kernel_sources()
            .into_iter()
            .filter(|(_, source)| source.contains("run_command("))
            .map(|(name, _)| name)
            .collect();
        assert_eq!(callers.len(), 4, "exec.rs and its callers: {callers:?}");
        assert_eq!(
            channel.matches("run_command(stack,").count(),
            1,
            "channel.rs calls run_command only from channel_phase"
        );
        let phase = block_after(&channel, "pub(super) fn channel_phase(", "channel_phase");
        assert!(phase.contains("run_command(stack,"));
        // The other two callers: the ring-0 pump's exec step, and ABI 80.
        let accept = code("kernel/src/sshd/accept.rs");
        assert_eq!(accept.matches("run_command(").count(), 1);
        let step = block_after(&accept, "fn step_enc_channel_exec(", "exec step");
        assert!(step.contains("exec::run_command("));
        let ring3 = code("kernel/src/sshd/ring3.rs");
        assert_eq!(ring3.matches("run_command(").count(), 1);
        let worker = block_after(&ring3, "fn exec_worker()", "exec_worker");
        assert!(worker.contains("exec::run_command("));
        assert_eq!(
            ring3.matches("exec_worker").count(),
            2,
            "the worker is only defined and staged, never called on the small stack"
        );
    }

    /// Defects read back from the MacBook's own boot log (2026-12-23): a
    /// bridge window taken for a BAR refused the WiFi card, a disk record per
    /// HID report flooded the log, and an "SD" driver wrote to the chipset's
    /// performance counters.
    #[test]
    fn macbook_boot_log_defects_stay_fixed() {
        let ath = code("kernel/src/ath.rs");
        assert_eq!(
            ath.matches("pci::memory_bars(other.header_type, raw)")
                .count(),
            1
        );
        assert!(!ath.contains("for bar_off in"));

        let usb = code("kernel/src/usb.rs");
        let gated = usb.matches("if self.last_report_len == 0 {").count();
        assert_eq!(usb.matches("crate::logdisk::log(0xF5,").count(), 2);
        assert_eq!(gated, 2, "one record per device, not one per report");

        // The "SMBus / SMC" driver talked to an address with no SMC behind it.
        for gone in ["kernel/src/sdhost.rs", "kernel/src/smbus.rs"] {
            assert!(!repo_root().join(gone).exists(), "{gone}");
        }
        // EHCI is inventoried, never written, so UHCI keeps its keyboard.
        let ehci = code("kernel/src/ehci.rs");
        assert!(!ehci.contains("write"));
        assert_eq!(ehci.matches("read32(base + operational, ").count(), 2);

        // A dead link must end in a reset, not in a frozen screen.
        let sky2 = code("kernel/src/sky2.rs");
        let fatal = block_after(&sky2, "fn fatal(", "sky2 fatal");
        assert!(fatal.contains("crate::power::reboot()") && !fatal.contains("halt()"));
        assert!(fatal.contains("if crate::power::interrupts_enabled() {"));

        // The drivers tab: nothing without a driver may read as loaded.
        let syscall = code("kernel/src/userland/syscall.rs");
        assert!(syscall.contains("needs_driver || matches!(dev.class, 0x06 | 0x11)"));
        assert!(!raw("kernel/src/hwdetect.rs").contains("SD controller"));
    }

    /// ABI 80 can run every remote command: only the spawned sshd may use it,
    /// everything is checked before the command runs, and the service reaches
    /// it from the authenticated channel phase alone.
    #[test]
    fn sshd_exec_is_gated_before_it_runs() {
        let ring3 = code("kernel/src/sshd/ring3.rs");
        let call = block_after(&ring3, "fn sys_sshd_exec(", "sys_sshd_exec");
        let call = &call.split_whitespace().collect::<Vec<_>>().join(" ");
        let run = index_of(call, "on_big_stack()", "sys_sshd_exec");
        for gate in [
            "SERVICE_PID.load(Ordering::Acquire) != sched::current_pid() || crate::services::timer_pump_armed()",
            "out_len != EXEC_OUT_CAP as u64",
            "userptr::validate_write(out, EXEC_OUT_CAP)",
            "userptr::validated_slice(cmd, cmd_len as usize)",
            "try_acquire_busy()",
        ] {
            assert!(index_of(call, gate, "sys_sshd_exec") < run, "{gate}");
        }
        let worker = block_after(&ring3, "fn exec_worker()", "exec_worker");
        assert_eq!(worker.matches("asm!(").count(), 2);
        // The instructions are string literals, so read them in the raw text.
        let source = raw("kernel/src/sshd/ring3.rs");
        let on = index_of(&source, "asm!(\"sti\", options(nostack))", "ring3.rs");
        let ran = index_of(&source, "super::exec::run_command(", "ring3.rs");
        let off = index_of(&source, "asm!(\"cli\", options(nostack))", "ring3.rs");
        assert!(
            on < ran && ran < off,
            "interrupts are enabled for the command only, and masked again"
        );

        let sshd = crate::f15_pins::tests::code("user/sshd/src/main.rs");
        assert_eq!(sshd.matches("sys::sshd_exec(").count(), 1);
        assert_eq!(sshd.matches("run_command(").count(), 2);
        let phase = block_after(&sshd, "fn channel_phase(", "user/sshd");
        assert!(phase.contains("run_command("));
        // One call, after the loop that ends only on an accepted signature.
        assert_eq!(sshd.matches("channel_phase(").count(), 2);
        let accepted = index_of(&sshd, "AuthOutcome::Accepted => {", "user/sshd");
        let open = index_of(&sshd, "channel_phase(&mut wire)?;", "user/sshd");
        assert!(accepted < open);
    }

    /// The port, the named arm deadline, and the wrong-peer re-arm path are
    /// pinned (§8 F2).
    #[test]
    fn screenshot_race_spec_is_pinned() {
        let shot = code("kernel/src/screenshot.rs");
        assert!(shot.contains("pub const PORT: u16 = 2226;"));
        assert!(shot.contains("const ARM_DEADLINE_MS: u64 = 60_000;"));
        let wrong = block_after(&shot, "if !peer_matches(remote.addr) {", "wrong peer");
        assert!(wrong.contains(".abort()"));
        assert!(wrong.contains("relisten_or_disarm"));
        let arm = block_after(&shot, "pub fn arm(", "screenshot::arm");
        assert!(arm.contains("screenshot_listen(PORT"));
        assert!(arm.contains("PHASE_ARMED"));
    }

    // --- the soft-TX window -------------------------------------------------

    /// The pump-only soft-TX mode: `TxToken::consume` still halts outside the
    /// flag, and the bounded network step opens the window around its stack
    /// work only (D-54: both pump paths share this one step).
    #[test]
    fn soft_tx_mode_is_pump_only() {
        let netstack = code("kernel/src/netstack.rs");
        let tx = block_after(&netstack, "impl TxToken for Tx<'_> {", "TxToken");
        assert!(tx.contains("SOFT_TX.load"));
        assert!(
            tx.contains("crate::halt()"),
            "the fail-closed halt must remain the default path"
        );
        let services = code("kernel/src/services.rs");
        let step = block_after(&services, "fn network_step(", "network_step");
        let on = index_of(step, "set_soft_tx(true)", "network_step");
        let poll = index_of(step, "stack.poll()", "network_step");
        let off = index_of(step, "set_soft_tx(false)", "network_step");
        assert!(
            on < poll && poll < off,
            "the soft window must wrap the bounded stack step"
        );
    }

    // --- IRQ-context rule ---------------------------------------------------

    /// Bounded network work from the timer path, nothing else (D-54 amendment
    /// of packet §4 rule 4).
    ///
    /// Packet 46 banned *all* network work in an IRQ handler because the pump
    /// then also served the **blocking** sshd session. D-54 measured the cost
    /// of that ban: a shell parked in `gfx_wait_event` (`sti; hlt; cli`) only
    /// pumps when it yields, so a real router's DHCP timeline ran past it.
    /// The rule is therefore narrowed, not dropped:
    ///
    /// - the IRQ sources still never name `netstack::`, `stack.poll`,
    ///   `lazy_dhcp_step` or `screenshot::pump` directly;
    /// - the **only** IRQ-visible entry point is `services::tick_timer()`;
    /// - that slice does the non-blocking `network_step` and never the
    ///   blocking `serve_ready` (pinned in `d53_pins`);
    /// - the yield pump keeps exactly one caller (`sys_yield`).
    #[test]
    fn no_network_poll_in_an_irq_handler() {
        for path in ["kernel/src/idt.rs", "kernel/src/pit.rs"] {
            let source = code(path);
            for needle in [
                "netstack::",
                "stack.poll",
                "lazy_dhcp_step",
                "screenshot::pump",
                "serve_ready",
            ] {
                assert!(
                    !source.contains(needle),
                    "{path} must not run network work directly ({needle})"
                );
            }
        }
        let idt = code("kernel/src/idt.rs");
        assert!(
            idt.contains("crate::services::tick_timer()"),
            "the timer path's only network entry point is the bounded slice"
        );
        let mut yield_sites = Vec::new();
        let mut timer_sites = Vec::new();
        for (name, source) in kernel_sources() {
            for line in source.lines() {
                if line.contains("services::tick(") {
                    yield_sites.push(name.clone());
                }
                if line.contains("services::tick_timer(") {
                    timer_sites.push(name.clone());
                }
            }
        }
        assert_eq!(
            yield_sites,
            vec!["kernel/src/userland/syscall.rs".to_string()],
            "the yield pump must have exactly one caller"
        );
        assert_eq!(
            timer_sites,
            vec!["kernel/src/idt.rs".to_string()],
            "the timer pump must have exactly one caller: the IRQ0 arm"
        );
    }

    // --- the reboot command -------------------------------------------------

    /// `reboot` resets; it never installs (D-9): the branch calls only the
    /// 8042 reset path, with no disk/partition/bootloader/filesystem write.
    #[test]
    fn reboot_command_only_resets() {
        let channel = raw("kernel/src/sshd/exec.rs");
        let reboot = block_after(&channel, "if rest == b\"reboot\" {", "reboot branch");
        assert!(reboot.contains("crate::power::reboot()"));
        for forbidden in [
            "install::",
            "fs::",
            "ata::",
            "ahci::",
            "grub",
            "format_fat16",
            "write_lba",
        ] {
            assert!(
                !reboot.contains(forbidden),
                "the reboot branch must not touch {forbidden}"
            );
        }
    }

    // --- the lanes ----------------------------------------------------------

    /// The `smoke-ssh` third/fourth phases and the tabshell screenshot scene
    /// are wired to the same helpers and vectors the lane runs.
    #[test]
    fn lanes_run_the_screenshot_and_reboot_phases() {
        let ssh = code("xtask/src/lane_ssh.rs");
        let run = block_after(
            ssh.as_str(),
            "pub(crate) fn run_two_vm_ssh(",
            "run_two_vm_ssh",
        );
        assert!(run.contains("run_screenshot_probe("));
        assert!(run.contains("run_reboot_probe("));
        assert!(run.contains("SHOT_PORT"));
        assert!(ssh.contains("pub(crate) const SHOT_PORT: u16 = 2226;"));
        let tab = code("xtask/src/lane_tabshell.rs");
        assert!(tab.contains("screenshot_scene(iso_dir"));
        assert!(raw("xtask/src/lane_tabshell.rs").contains("TABSHELL_DHCP_OK"));
    }

    /// The operator-measured 3 MB stall: the dump must be **driven** on the
    /// boot-chain serve path (no periodic pump there), and every layer —
    /// kernel transfer, kernel progress, lane fetch — must be bounded.
    #[test]
    fn screenshot_transfer_and_fetch_are_bounded() {
        let accept = code("kernel/src/sshd/accept.rs");
        let served = block_after(accept.as_str(), "pub(crate) fn serve_once(", "serve_once");
        assert!(
            served.contains("crate::screenshot::armed()"),
            "serve_once must drive an armed dump (the boot chain has no pump)"
        );
        assert!(
            served.contains("crate::screenshot::abort("),
            "the drive loop must abort at its deadline"
        );
        assert!(
            !block_after(accept.as_str(), "pub(crate) fn serve_ready(", "serve_ready")
                .contains("screenshot::pump"),
            "serve_ready is driven by the services pump, not a second loop"
        );

        let shot = code("kernel/src/screenshot.rs");
        assert!(shot.contains("TRANSFER_DEADLINE_MS"));
        assert!(shot.contains("STALL_DEADLINE_MS"));
        assert!(shot.contains("pub(crate) fn abort("));
        assert!(shot.contains("LAST_PROGRESS_MS"));

        // Four sequential connections: VM2, interop, screenshot, reboot.
        assert!(code("kernel/src/sshd.rs").contains("const SESSIONS_PER_CALL: u32 = 4;"));

        let ssh = code("xtask/src/lane_ssh.rs");
        assert!(ssh.contains("SSH_FETCH_TIMEOUT_SECS"));
        assert!(raw("xtask/src/lane_ssh.rs").contains("\"timeout\""));
        let tab = code("xtask/src/lane_tabshell.rs");
        assert!(tab.contains("FETCH_TIMEOUT_SECS"));
        assert!(tab.contains("set_read_timeout"));
        assert!(raw("xtask/src/lane_tabshell.rs").contains("\"timeout\""));
    }

    /// The kernel arm leaves the screenshot socket closed until the exec:
    /// the boot branch never names the screenshot service.
    #[test]
    fn boot_never_arms_the_screenshot_port() {
        let main = code("kernel/src/main.rs");
        assert!(
            !main.contains("screenshot::arm")
                && !main.contains("screenshot_listen")
                && !main.contains("screenshot::listen"),
            "the screenshot port is armed only by the authenticated exec"
        );
        let services = code("kernel/src/services.rs");
        assert!(
            !services.contains("screenshot::arm") && !services.contains("screenshot_listen"),
            "the pump arms no screenshot listener"
        );
    }
}
