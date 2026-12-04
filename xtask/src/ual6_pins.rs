//! Host-side source projections for UAL-6's kernel-only review invariants.
//!
//! The kernel is never host-tested (D-11), so these tests inspect the shipped
//! source rather than a model of it. They are structural guards, not a Rust
//! parser and not a substitute for the operator's runtime lanes.

#[cfg(test)]
mod tests {
    use crate::repo_root;
    use std::path::PathBuf;

    const CONSOLE: &str = "kernel/src/userland/console.rs";
    const GFX_EVENT: &str = "kernel/src/userland/gfx_event.rs";
    const USERLAND_DIR: &str = "kernel/src/userland";

    fn read(relative: &str) -> String {
        std::fs::read_to_string(repo_root().join(relative))
            .unwrap_or_else(|error| panic!("failed to read {relative}: {error}"))
    }

    fn compact(source: &str) -> String {
        source.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Return the first brace-delimited block following a unique source anchor.
    fn block_after<'a>(source: &'a str, anchor: &str, context: &str) -> &'a str {
        assert_eq!(
            source.matches(anchor).count(),
            1,
            "{context}: source anchor must occur exactly once: {anchor:?}"
        );
        let anchor_at = source
            .find(anchor)
            .unwrap_or_else(|| panic!("{context}: missing source anchor {anchor:?}"));
        let after_anchor = &source[anchor_at + anchor.len()..];
        let open = after_anchor
            .find('{')
            .unwrap_or_else(|| panic!("{context}: missing block after {anchor:?}"));
        let body = &after_anchor[open + 1..];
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
        panic!("{context}: unclosed block after {anchor:?}")
    }

    fn userland_sources() -> Vec<(PathBuf, String)> {
        let directory = repo_root().join(USERLAND_DIR);
        let mut files = std::fs::read_dir(&directory)
            .unwrap_or_else(|error| panic!("failed to read {}: {error}", directory.display()))
            .map(|entry| {
                entry
                    .unwrap_or_else(|error| panic!("failed to read a userland entry: {error}"))
                    .path()
            })
            .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
            .collect::<Vec<_>>();
        files.sort();
        files
            .into_iter()
            .map(|path| {
                let source = std::fs::read_to_string(&path)
                    .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
                (path, source)
            })
            .collect()
    }

    #[test]
    fn key_vocabulary_has_exactly_one_source_and_preserves_the_wire_bytes() {
        let console = read(CONSOLE);
        let gfx_event = read(GFX_EVENT);
        assert!(
            console.contains(
                "pub(in crate::userland) fn encode_key(key: crate::keyboard::Key) -> Option<u32>"
            ),
            "{CONSOLE}: the shared encoder must be visible to userland and return Option<u32>"
        );

        let encoder = compact(block_after(
            &console,
            "pub(in crate::userland) fn encode_key",
            "console::encode_key",
        ));
        for required in [
            "Key::Char(c) if c.is_ascii() => c as u8 as i64",
            "Key::Char(_) => return None",
            "Key::Enter => 0x0D",
            "Key::Backspace => 0x08",
            "Key::Tab => 0x09",
            "Key::Esc => 0x1B",
            "Key::Delete => 0x7F",
            "Key::Up => KEY_EXT_BASE",
            "Key::Down => KEY_EXT_BASE + 1",
            "Key::Left => KEY_EXT_BASE + 2",
            "Key::Right => KEY_EXT_BASE + 3",
            "Key::Home => KEY_EXT_BASE + 4",
            "Key::End => KEY_EXT_BASE + 5",
            "Key::PageUp => KEY_EXT_BASE + 6",
            "Key::PageDown => KEY_EXT_BASE + 7",
            "Some(code as u32)",
        ] {
            assert!(
                encoder.contains(required),
                "console::encode_key: the key_read wire vocabulary changed: missing {required:?}"
            );
        }

        let key_read = compact(block_after(
            &console,
            "fn sys_key_read()",
            "console::sys_key_read",
        ));
        assert!(
            key_read.contains("Some(event) => encode_key(event).map_or(0, i64::from),"),
            "console::sys_key_read must preserve the non-ASCII None -> 0 behaviour"
        );
        assert_eq!(
            gfx_event.matches("console::encode_key(").count(),
            2,
            "{GFX_EVENT}: refusal and record encoding must both use the console's one encoder"
        );
        assert!(
            !gfx_event.contains("KEY_EXT_BASE"),
            "{GFX_EVENT}: the extended-key base belongs only to the console encoder"
        );

        let mut encoder_definitions = 0usize;
        let mut mapping_tables = Vec::new();
        for (path, source) in userland_sources() {
            encoder_definitions += source.matches("fn encode_key(").count();
            let projected = compact(&source);
            let table_markers = [
                "Key::Enter => 0x0D",
                "Key::Up => KEY_EXT_BASE",
                "Key::PageDown => KEY_EXT_BASE + 7",
            ];
            let hits = table_markers
                .iter()
                .filter(|marker| projected.contains(**marker))
                .count();
            if hits != 0 {
                assert_eq!(
                    hits,
                    table_markers.len(),
                    "{}: a partial second key table would silently drift",
                    path.display()
                );
                mapping_tables.push(path);
            }
        }
        assert_eq!(
            encoder_definitions, 1,
            "kernel/src/userland must define exactly one encode_key function"
        );
        assert_eq!(
            mapping_tables,
            vec![repo_root().join(CONSOLE)],
            "the complete key-mapping table must exist only in {CONSOLE}"
        );
    }

    #[test]
    fn drop_counters_feed_a_real_accessor_and_both_once_per_boot_diagnostics() {
        let gfx_event = read(GFX_EVENT);
        let dropped = compact(block_after(
            &gfx_event,
            "pub(in crate::userland) fn dropped(&self) -> u32",
            "EventState::dropped",
        ));
        assert!(
            dropped.contains("self.queue.dropped().saturating_add(self.non_ascii_dropped)"),
            "EventState::dropped must sum queue-overflow and non-ASCII refusals"
        );

        let non_ascii = block_after(&gfx_event, "fn drop_non_ascii", "gfx_event::drop_non_ascii");
        assert!(
            non_ascii
                .contains("state.non_ascii_dropped = state.non_ascii_dropped.saturating_add(1)"),
            "the non-ASCII refusal must still increment its counter"
        );
        let overflow = block_after(&gfx_event, "fn push_event", "gfx_event::push_event");
        for (body, diagnostic) in [
            (
                non_ascii,
                "gfx: non-ASCII key event dropped (not delivered, dropped={})",
            ),
            (
                overflow,
                "gfx: event queue overflow (dropped events refused, dropped={})",
            ),
        ] {
            assert!(
                body.contains(diagnostic),
                "the once-per-boot diagnostic lost its running drop count: {diagnostic:?}"
            );
            assert_eq!(
                body.matches("state.dropped()").count(),
                1,
                "the diagnostic must read EventState::dropped, not merely increment counters"
            );
        }
    }

    #[test]
    fn owner_teardown_is_guarded_by_the_recorded_console_token() {
        let console = read(CONSOLE);
        let gfx_event = read(GFX_EVENT);
        let new_state = compact(block_after(&gfx_event, "const fn new()", "EventState::new"));
        assert!(
            new_state.contains("owner_pid: None"),
            "EventState must start without a recorded owner"
        );

        let validate = compact(block_after(
            &gfx_event,
            "fn validate_request",
            "gfx_event::validate_request",
        ));
        let claim = validate
            .find("let perm = console::claim_or_check();")
            .unwrap_or_else(|| panic!("validate_request lost the console ownership claim"));
        let refusal = validate
            .find("return Err(perm);")
            .unwrap_or_else(|| panic!("validate_request lost its EPERM propagation"));
        let record = validate
            .find("with_state(|state| state.owner_pid = console::owner());")
            .unwrap_or_else(|| panic!("validate_request must mirror the claimed console owner"));
        assert!(
            claim < refusal && refusal < record,
            "a foreign consumer must get EPERM before the service records an owner or pumps input"
        );
        let claim_body = compact(block_after(
            &console,
            "pub(in crate::userland) fn claim_or_check()",
            "console::claim_or_check",
        ));
        assert!(
            claim_body.contains("owner_pid if owner_pid == me => 0")
                && claim_body.contains("_ => EPERM"),
            "the existing first-use console token and its EPERM contract must remain unchanged"
        );

        let release = block_after(
            &gfx_event,
            "pub(in crate::userland) fn release_pid(pid: u32)",
            "gfx_event::release_pid",
        );
        let guarded = compact(block_after(
            release,
            "if state.owner_pid == Some(pid)",
            "gfx_event::release_pid owner guard",
        ));
        for required in [
            "state.queue.pop()",
            "state.previous_buttons = 0;",
            "state.owner_pid = None;",
        ] {
            assert!(
                guarded.contains(required),
                "release_pid: owner teardown lost {required:?} from its pid guard"
            );
        }
    }
}
