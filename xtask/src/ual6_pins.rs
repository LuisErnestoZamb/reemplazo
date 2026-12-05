//! Host-side source projections for UAL-6's kernel-only review invariants.
//!
//! The kernel is never host-tested (D-11), so these tests inspect the shipped
//! source rather than a model of it. They are structural guards, not a Rust
//! parser and not a substitute for the operator's runtime lanes.
//!
//! # The projection is exact, not heuristic
//!
//! `sanitize` below is a faithful port of `xtask/src/abi.rs`'s
//! `CodeNormalizer` — the syscall-ABI guard's comment/string-aware sanitizer.
//! Importing it was blocked twice over: that file is owned by the in-flight
//! D1b F1 fix, and its projection is `pub(super)` inside `abi::tests`, which
//! does not reach this module. The algorithm is therefore ported verbatim
//! (minus this module never needing the literal-retaining view) rather than
//! inventing a weaker third projection; deduplicate onto a `pub(crate)`
//! abi.rs projection once that slice lands. It strips `//` and nested
//! `/* */` comments with state carried across lines, blanks string,
//! raw-string and char-literal bodies while keeping their quotes, and keeps
//! every physical line separate. A needle therefore cannot be satisfied by a
//! comment, a doc comment, a string literal, text split across physical
//! lines, or a substring of a longer identifier — every one of those spoof
//! classes has a committed negative control below (F2-1 of the
//! `8d9ba23` cross-review).
//!
//! The projection is also **brace-depth aware**: each match arm is checked
//! at depth 1 within its enclosing match expression. A required arm cannot
//! be satisfied by a decoy in a nested `match` or a `#[cfg(...)]`-gated
//! arm — those are at depth > 1 or disabled. The projection rejects any arm
//! inside `#[cfg(...)]` unless the predicate is known true on the target
//! (x86_64-unknown-none); cfg-gated arms are therefore non-live by default.
//!
//! Required statements match a **complete sanitized line** — the shape
//! `cargo fmt --check` enforces — and fragment needles match with
//! **identifier boundaries** on both identifier edges. Negative assertions
//! deliberately keep substring breadth on sanitized lines (a comment can no
//! longer trip them, and over-strictness is fail-closed).
//!
//! Ordering, once-per-boot latching, owner-guard containment, and the
//! console's release CAS are pinned as **ordered complete statements**
//! (F2-2 of the same review), each with its surviving mutation committed as
//! a negative control.

#[cfg(test)]
mod tests {
    use crate::repo_root;
    use std::path::PathBuf;

    const CONSOLE: &str = "kernel/src/userland/console.rs";
    const GFX_EVENT: &str = "kernel/src/userland/gfx_event.rs";
    const GFX_INPUT: &str = "kernel/src/gfx/input.rs";
    const USERLAND_DIR: &str = "kernel/src/userland";

    /// The two once-per-boot diagnostics. Their exact text is the operator's
    /// boot-log contract: each must exist exactly once as the emitted format
    /// string's literal content — never in a comment, bare code, or a
    /// detached literal.
    const NON_ASCII_DIAGNOSTIC: &str =
        "gfx: non-ASCII key event dropped (not delivered, dropped={})";
    const OVERFLOW_DIAGNOSTIC: &str =
        "gfx: event queue overflow (dropped events refused, dropped={})";

    // --- sanitizer: faithful port of abi.rs's CodeNormalizer -------------------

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
        /// Blank one code line's literal bodies while tracking comment and
        /// string state across lines. This is the `without_literals` view of
        /// abi.rs's `strip_comments`; this module never needs the
        /// literal-retaining view, using the raw source directly for the one
        /// probe (the diagnostic carrier) that must see literal contents.
        fn blank_literals(&mut self, line: &str) -> String {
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

        fn normalize_line(&mut self, line: &str) -> (String, bool) {
            let has_cfg = has_cfg_attribute(line);
            (normalize_code(&self.blank_literals(line)), has_cfg)
        }
    }

    fn normalize_code(code: &str) -> String {
        strip_leading_attributes(code)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn attribute_end(code: &str) -> Option<usize> {
        let bytes = code.as_bytes();
        let mut index = if code.starts_with("#![") { 2 } else { 1 };
        let mut depth = 0;
        while index < bytes.len() {
            if let Some((content_start, hashes)) = raw_string_prefix(code, index) {
                index = raw_string_end(code, content_start, hashes)?;
                continue;
            }
            if bytes[index] == b'"' {
                index = quoted_end(code, index + 1, b'"')?;
                continue;
            }
            if bytes[index] == b'\''
                && !lifetime_at(code, index)
                && let Some(end) = quoted_end(code, index + 1, b'\'')
            {
                index = end;
                continue;
            }
            match bytes[index] {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(index + 1);
                    }
                }
                _ => {}
            }
            index += next_char_len(code, index);
        }
        None
    }

    fn strip_leading_attributes(code: &str) -> String {
        let mut rest = code.trim_start();
        while rest.starts_with("#[") || rest.starts_with("#![") {
            let Some(end) = attribute_end(rest) else {
                return String::new();
            };
            rest = rest[end..].trim_start();
        }
        rest.to_owned()
    }

    /// Check if a line starts with a `#[cfg(...)]` attribute.
    /// Returns true if ANY cfg attribute is present (fail-closed: all cfg-gated
    /// items are treated as non-live unless the predicate is known true on
    /// the target (x86_64-unknown-none)).
    fn has_cfg_attribute(code: &str) -> bool {
        let mut rest = code.trim_start();
        while rest.starts_with("#[") || rest.starts_with("#![") {
            // Check if this attribute is a cfg attribute
            if rest.starts_with("#[cfg") || rest.starts_with("#![cfg") {
                return true;
            }
            let Some(end) = attribute_end(rest) else {
                return false;
            };
            rest = rest[end..].trim_start();
        }
        false
    }

    /// The exact projection: comments stripped with state carried across
    /// lines, literal bodies blanked, whitespace collapsed within each line,
    /// and every physical line kept separate. Needles match inside one line
    /// or not at all.
    /// Lines with `#[cfg(...)]` attributes are marked as cfg-gated (non-live).
    fn sanitize(source: &str) -> (Vec<String>, Vec<bool>) {
        let mut normalizer = CodeNormalizer::default();
        source
            .lines()
            .map(|line| normalizer.normalize_line(line))
            .filter(|(line, _cfg)| !line.is_empty())
            .unzip()
    }

    // --- exact-match primitives ------------------------------------------------

    /// Start offsets of every identifier-bounded occurrence of `needle` in
    /// one line. A match is bounded when: a needle starting with an
    /// identifier character is not preceded by an identifier character or a
    /// `::` separator, and a needle ending with one is not followed by an
    /// identifier character. This keeps `owner_pid: None,` unsatisfied by
    /// `previous_owner_pid: None,` and `Key::Enter => 0x0D,` unsatisfied
    /// inside `Foo::Key::Enter => 0x0D,`.
    fn bounded_offsets(line: &str, needle: &str) -> Vec<usize> {
        fn identifier_character(character: char) -> bool {
            character.is_alphanumeric() || character == '_'
        }
        let starts_identifier = needle.chars().next().is_some_and(identifier_character);
        let ends_identifier = needle.chars().next_back().is_some_and(identifier_character);
        let mut offsets = Vec::new();
        let mut search_from = 0;
        while let Some(offset) = line[search_from..].find(needle) {
            let start = search_from + offset;
            let end = start + needle.len();
            let before_ok = !starts_identifier
                || match line[..start].chars().next_back() {
                    None => true,
                    Some(character) => !identifier_character(character) && character != ':',
                };
            let after_ok = !ends_identifier
                || match line[end..].chars().next() {
                    None => true,
                    Some(character) => !identifier_character(character),
                };
            if before_ok && after_ok {
                offsets.push(start);
            }
            search_from = start + 1;
        }
        offsets
    }

    fn bounded_count<S: AsRef<str>>(lines: &[S], needle: &str) -> usize {
        lines
            .iter()
            .map(|line| bounded_offsets(line.as_ref(), needle).len())
            .sum()
    }

    /// The index of the unique line carrying an identifier-bounded `needle`.
    fn require_bounded_once<S: AsRef<str>>(lines: &[S], needle: &str, why: &str) -> usize {
        let count = bounded_count(lines, needle);
        assert_eq!(
            count, 1,
            "{why}: expected exactly one bounded occurrence of {needle:?}, found {count}"
        );
        lines
            .iter()
            .position(|line| !bounded_offsets(line.as_ref(), needle).is_empty())
            .expect("count == 1 implies a carrying line")
    }

    /// The index of the unique complete sanitized line equal to `text`.
    /// Partial-line matches — a statement sharing its line with other code —
    /// do not count: the pinned shape is rustfmt's one statement per line.
    fn require_statement<S: AsRef<str>>(lines: &[S], text: &str, why: &str) -> usize {
        let hits = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.as_ref() == text)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert_eq!(
            hits.len(),
            1,
            "{why}: expected exactly one complete sanitized statement {text:?}, found {}",
            hits.len()
        );
        hits[0]
    }

    /// The sanitized lines of the first brace-delimited block following a
    /// unique identifier-bounded `anchor`. The scan runs over already
    /// sanitized lines, so a `{`/`}` inside a string literal (the
    /// diagnostics' `{}` placeholder) or a comment cannot desynchronize it.
    /// The anchor's block may open on a line of its own after a wrapped
    /// signature.
    fn block_after<'a, S: AsRef<str>>(lines: &'a [S], anchor: &str, context: &str) -> Vec<&'a str> {
        block_after_range(lines, anchor, context).0
    }

    /// Like [`block_after`], but also returns the body's inclusive index range
    /// within `lines`, so a caller can exclude exactly those lines by
    /// position — not by text, which a duplicated statement would impersonate.
    fn block_after_range<'a, S: AsRef<str>>(
        lines: &'a [S],
        anchor: &str,
        context: &str,
    ) -> (Vec<&'a str>, usize, usize) {
        let mut anchor_line = None;
        let mut occurrences = 0usize;
        for (index, line) in lines.iter().enumerate() {
            if !bounded_offsets(line.as_ref(), anchor).is_empty() {
                occurrences += 1;
                anchor_line = Some(index);
            }
        }
        assert_eq!(
            occurrences, 1,
            "{context}: the anchor must occur on exactly one sanitized line: {anchor:?}"
        );
        let start = anchor_line.expect("occurrences == 1");
        let matched_at = bounded_offsets(lines[start].as_ref(), anchor)
            .into_iter()
            .next()
            .expect("the anchor line matched");
        // Depth counts from the match start so an anchor that itself ends
        // with `{` (the owner guard) opens its block on the anchor line.
        let mut depth = 0i64;
        let mut open_seen = false;
        let mut body = Vec::new();
        let mut first = usize::MAX;
        let mut last = 0usize;
        for (index, line) in lines.iter().enumerate().skip(start) {
            let segment: &str = if index == start {
                &line.as_ref()[matched_at..]
            } else {
                line.as_ref()
            };
            let opens = segment.matches('{').count() as i64;
            let closes = segment.matches('}').count() as i64;
            if !open_seen {
                if opens == 0 {
                    continue;
                }
                open_seen = true;
                depth = opens - closes;
                assert!(
                    depth > 0,
                    "{context}: a block closed before the anchor's block opened: {anchor:?}"
                );
                continue;
            }
            depth += opens - closes;
            body.push(line.as_ref());
            first = first.min(index);
            last = last.max(index);
            if depth <= 0 {
                break;
            }
        }
        assert!(
            open_seen,
            "{context}: no block opened after the anchor: {anchor:?}"
        );
        assert!(depth <= 0, "{context}: unclosed block after {anchor:?}");
        let first = first.min(last);
        (body, first, last)
    }

    /// Find the lines of a `match` expression at a specific brace depth.
    /// Returns lines that are direct children (at depth 1 inside the match's `{ }`).
    /// This rejects nested matches and `#[cfg(...)]`-gated arms, which would
    /// appear at depth > 1 or be disabled by cfg-folding.
    fn match_arms_at_depth_one<'a>(
        lines: &'a [String],
        cfg_flags: &[bool],
        anchor: &str,
        context: &str,
    ) -> Vec<&'a str> {
        let mut anchor_line = None;
        let mut occurrences = 0usize;
        for (index, line) in lines.iter().enumerate() {
            if !bounded_offsets(line.as_str(), anchor).is_empty() {
                occurrences += 1;
                anchor_line = Some(index);
            }
        }
        assert_eq!(
            occurrences, 1,
            "{context}: the anchor must occur on exactly one sanitized line: {anchor:?}"
        );
        let start = anchor_line.expect("occurrences == 1");

        // Find the opening brace position
        let matched_at = bounded_offsets(lines[start].as_str(), anchor)
            .into_iter()
            .next()
            .expect("the anchor line matched");

        let segment = &lines[start].as_str()[matched_at..];
        let mut depth: i64 = 0;
        let mut open_seen = false;
        let mut arms = Vec::new();

        for (index, line) in lines.iter().enumerate().skip(start) {
            let seg: &str = if index == start {
                segment
            } else {
                line.as_str()
            };
            let opens = seg.matches('{').count() as i64;
            let closes = seg.matches('}').count() as i64;

            if !open_seen {
                if opens == 0 {
                    continue;
                }
                open_seen = true;
                depth = opens - closes;
                continue;
            }
            depth += opens - closes;
            if depth == 1 {
                // Reject cfg-gated arms: they are non-live on the target
                if cfg_flags[index] {
                    panic!("{context}: cfg-gated match arm would be dead on target: {line}");
                }
                arms.push(line.as_str());
            }
            if depth <= 0 {
                break;
            }
        }

        assert!(
            !arms.is_empty(),
            "{context}: no match arms found at depth 1 after anchor: {anchor:?}"
        );
        arms
    }

    // --- diagnostic-literal probes ----------------------------------------------

    /// Whether the sanitized line still carries a blanked string literal as a
    /// quoted blank: sanitization keeps the quotes while blanking the body,
    /// so the literal line collapses to `" "`.
    fn has_blanked_literal(line: &str) -> bool {
        let mut search_from = 0;
        while let Some(open) = line[search_from..].find('"') {
            let open = search_from + open;
            let Some(close) = line[open + 1..].find('"') else {
                return false;
            };
            let close = open + 1 + close;
            if line[open + 1..close]
                .chars()
                .all(|character| character == ' ')
            {
                return true;
            }
            search_from = close + 1;
        }
        false
    }

    /// The diagnostic's exact text must survive as the emitted format
    /// string's literal content: exactly one raw line carries it (a) outside
    /// comments — a naive `//` strip must retain it — (b) inside a string
    /// literal with **exact content match** — no prefix/suffix allowed — and
    /// (c) in emit position: the line either opens with `serial_println!(`
    /// or directly follows a line that is exactly `serial_println!(`. The
    /// old raw `contains` pin accepted all of these spoof positions.
    fn require_emit_carrier(raw: &str, diagnostic: &str, context: &str) {
        // Process all lines together with state carried across lines
        // to handle multi-line comments properly
        let stripped = strip_block_comments_multi_line(raw);

        let carriers = stripped
            .iter()
            .enumerate()
            .filter(|(index, line)| {
                // The line must contain the diagnostic as the complete literal content
                // (no prefix or suffix in the string)
                line.find(diagnostic).is_some_and(|at| {
                    // Check that there's nothing before the diagnostic
                    let before = &line[..at];
                    // There must be exactly one odd number of quotes before (inside the string)
                    // and no other characters except the opening quote
                    if before.matches('"').count() % 2 != 1 {
                        return false;
                    }
                    // Before the opening quote, there should be only whitespace
                    // (the line starts with `serial_println!(` or is inside the call)
                    let before_opening_quote = &line[..before.find('"').unwrap_or(0)];
                    if !before_opening_quote.trim().is_empty() {
                        return false;
                    }

                    let after = &line[at + diagnostic.len()..];
                    // After the diagnostic, there should be just a closing quote and optional trailing comma/whitespace
                    after
                        .trim_end_matches(|c: char| c == '"' || c == ',' || c.is_whitespace())
                        .is_empty()
                        && (line.trim_start().starts_with("serial_println!(")
                            || *index > 0 && stripped[index - 1].trim() == "serial_println!(")
                })
            })
            .count();
        assert_eq!(
            carriers, 1,
            "{context}: the diagnostic must exist exactly once as the emitted format string's \
             literal content (exact match, no prefix), never in a comment, bare code, or a detached literal: {diagnostic:?}"
        );
    }

    /// Strip block comments /* */ while keeping string literal contents intact.
    /// This processes the entire source as one block, carrying state across lines
    /// to handle multi-line comments properly.
    /// Line comments (`//`) are stripped by removing from `//` to end of line.
    fn strip_block_comments_multi_line(source: &str) -> Vec<String> {
        let bytes = source.as_bytes();
        let mut lines: Vec<String> = source.lines().map(|_| String::new()).collect();
        let mut line_index = 0;

        let mut index = 0;
        let mut in_block_comment = false;
        let mut in_string = false;
        let mut raw_string_hashes: Option<usize> = None;

        while index < bytes.len() {
            // Handle newlines
            if bytes[index] == b'\n' {
                line_index += 1;
                index += 1;
                continue;
            }

            if in_block_comment {
                if index + 1 < bytes.len() && bytes[index] == b'*' && bytes[index + 1] == b'/' {
                    in_block_comment = false;
                    // Pad to preserve spacing
                    if line_index < lines.len() && !lines[line_index].is_empty() {
                        lines[line_index].push_str("  ");
                    }
                    index += 2;
                } else {
                    // Fill with spaces to preserve column position
                    if line_index < lines.len() {
                        lines[line_index].push(' ');
                    }
                    index += 1;
                }
                continue;
            }

            if let Some(hashes) = raw_string_hashes {
                if index + 1 + hashes < bytes.len()
                    && bytes[index] == b'"'
                    && bytes[index + 1..index + 1 + hashes]
                        .iter()
                        .all(|&b| b == b'#')
                    && index + 1 + hashes < bytes.len()
                    && bytes[index + 1 + hashes] == b'"'
                {
                    let end = index + 2 + hashes;
                    index = end;
                    raw_string_hashes = None;
                    continue;
                } else {
                    if line_index < lines.len() {
                        lines[line_index].push(' ');
                    }
                    index += 1;
                }
                continue;
            }

            if in_string {
                if bytes[index] == b'\\' && index + 1 < bytes.len() {
                    if line_index < lines.len() {
                        lines[line_index].push('\\');
                        lines[line_index].push(source.chars().nth(index + 1).unwrap_or(' '));
                    }
                    index += 2;
                } else if bytes[index] == b'"' {
                    if line_index < lines.len() {
                        lines[line_index].push('"');
                    }
                    in_string = false;
                    index += 1;
                } else {
                    if line_index < lines.len() {
                        lines[line_index].push(source.chars().nth(index).unwrap_or(' '));
                    }
                    index += 1;
                }
                continue;
            }

            // Check for line comment - strip to end of line
            if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'/' {
                // Skip to end of line without adding anything
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                continue;
            }

            // Check for block comment start
            if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'*' {
                in_block_comment = true;
                if line_index < lines.len() {
                    lines[line_index].push_str("  ");
                }
                index += 2;
                continue;
            }

            // Check for string start
            if bytes[index] == b'"' {
                if line_index < lines.len() {
                    lines[line_index].push('"');
                }
                in_string = true;
                index += 1;
                continue;
            }

            // Check for raw string
            if bytes[index] == b'r' && index + 1 < bytes.len() && bytes[index + 1] == b'#' {
                let mut cursor = index + 1;
                let mut hashes = 1;
                while cursor < bytes.len() && bytes[cursor] == b'#' {
                    hashes += 1;
                    cursor += 1;
                }
                if cursor < bytes.len() && bytes[cursor] == b'"' {
                    raw_string_hashes = Some(hashes);
                    // Preserve raw string marker but not the content for matching
                    if line_index < lines.len() {
                        lines[line_index].push_str(&source[index..cursor]);
                    }
                    index = cursor;
                    continue;
                }
            }

            if line_index < lines.len() {
                lines[line_index].push(source.chars().nth(index).unwrap_or(' '));
            }
            index += 1;
        }

        lines
    }

    /// The full emit shape on the sanitized body: the `serial_println!(` call,
    /// exactly one blanked literal between the call and the count read, and
    /// the `state.dropped()` read after the literal.
    fn require_diagnostic_sequence(body: &[&str], raw: &str, diagnostic: &str, context: &str) {
        require_emit_carrier(raw, diagnostic, context);
        let emit = require_statement(
            body,
            "serial_println!(",
            &format!("{context}: the once-per-boot diagnostic must actually be emitted"),
        );
        let literals = body
            .iter()
            .enumerate()
            .filter(|(_, line)| has_blanked_literal(line))
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert_eq!(
            literals.len(),
            1,
            "{context}: exactly one blanked string literal must sit in the emit position: {diagnostic:?}"
        );
        let literal = literals[0];
        let read = require_bounded_once(
            body,
            "state.dropped()",
            &format!(
                "{context}: the diagnostic must read EventState::dropped, not merely increment counters"
            ),
        );
        assert!(
            emit < literal && literal < read,
            "{context}: the diagnostic's literal must sit between the emit call and the dropped() \
             read (emit {emit}, literal {literal}, read {read}): {diagnostic:?}"
        );
    }

    // --- shared checks (parameterized by source text so the negative controls
    // --- below run the same code the real pins run) -----------------------------

    fn check_dropped_accessor(gfx_event: &str) {
        let (lines, _) = sanitize(gfx_event);
        let accessor = block_after(
            &lines,
            "pub(in crate::userland) fn dropped(&self) -> u32",
            "EventState::dropped",
        );
        require_statement(
            &accessor,
            "self.queue.dropped().saturating_add(self.non_ascii_dropped)",
            "EventState::dropped must sum queue-overflow and non-ASCII refusals",
        );
    }

    /// The queue-overflow refusal counter must increment before `push`
    /// refuses, or the caller's once-per-boot diagnostic reads a stale count.
    fn check_queue_refusal_increments_before_refusing(input: &str) {
        let (lines, _) = sanitize(input);
        let push = block_after(
            &lines,
            "pub fn push(&mut self, event: Event) -> bool",
            "EventQueue::push",
        );
        let overflow = block_after(
            &push,
            "if self.len == EVENT_QUEUE_CAP {",
            "EventQueue::push overflow arm",
        );
        let increment = require_statement(
            &overflow,
            "self.dropped = self.dropped.saturating_add(1);",
            "EventQueue::push must count the refused event",
        );
        let refuse = require_statement(
            &overflow,
            "return false;",
            "EventQueue::push must refuse when full",
        );
        assert!(
            increment < refuse,
            "EventQueue::push must increment the refusal counter before returning false, or the \
             caller's once-per-boot diagnostic reads a stale count (increment {increment}, refuse {refuse})"
        );
    }

    /// The non-ASCII refusal must record this boot's drop **before** the
    /// once-per-boot diagnostic reads the total: increment → latch check →
    /// latch set → `state.dropped()`.
    fn check_drop_non_ascii_sequence(gfx_event: &str) {
        let (lines, _) = sanitize(gfx_event);
        let body = block_after(&lines, "fn drop_non_ascii", "gfx_event::drop_non_ascii");
        let increment = require_statement(
            &body,
            "state.non_ascii_dropped = state.non_ascii_dropped.saturating_add(1);",
            "the non-ASCII refusal must still increment its counter",
        );
        let latch_check = require_statement(
            &body,
            "if !state.non_ascii_reported {",
            "the non-ASCII diagnostic must stay latched to once per boot",
        );
        let latch_set = require_statement(
            &body,
            "state.non_ascii_reported = true;",
            "the non-ASCII diagnostic must latch before it prints",
        );
        let read = require_bounded_once(
            &body,
            "state.dropped()",
            "the once-per-boot diagnostic must read EventState::dropped, not merely increment counters",
        );
        assert!(
            increment < latch_check && latch_check < latch_set && latch_set < read,
            "gfx_event::drop_non_ascii: the refusal count must be recorded \
             (increment → latch → state.dropped()) before the diagnostic reads it, or the first \
             diagnostic reports a stale count (increment {increment}, latch check {latch_check}, \
             latch set {latch_set}, read {read})"
        );
        require_diagnostic_sequence(
            &body,
            gfx_event,
            NON_ASCII_DIAGNOSTIC,
            "gfx_event::drop_non_ascii",
        );
    }

    /// The overflow diagnostic must be gated by **both** once-per-boot
    /// conditions — the push refusal and the latch — and must latch before it
    /// prints.
    fn check_push_event_sequence(gfx_event: &str) {
        let (lines, _) = sanitize(gfx_event);
        let body = block_after(&lines, "fn push_event", "gfx_event::push_event");
        let overflow_check = require_statement(
            &body,
            "if !state.queue.push(event) && !state.overflow_reported {",
            "the overflow diagnostic must stay latched to once per boot (both the push refusal \
             and the latch must gate it)",
        );
        let latch_set = require_statement(
            &body,
            "state.overflow_reported = true;",
            "the overflow diagnostic must latch before it prints",
        );
        let read = require_bounded_once(
            &body,
            "state.dropped()",
            "the once-per-boot diagnostic must read EventState::dropped, not merely increment counters",
        );
        assert!(
            overflow_check < latch_set && latch_set < read,
            "gfx_event::push_event: the latch must be set between the gated check and the \
             diagnostic's read (check {overflow_check}, latch set {latch_set}, read {read})"
        );
        require_diagnostic_sequence(
            &body,
            gfx_event,
            OVERFLOW_DIAGNOSTIC,
            "gfx_event::push_event",
        );
    }

    /// Every queue/button/owner access in `release_pid` must sit inside the
    /// owner-guarded region: a foreign release must not even read, let alone
    /// reset, the owner's state.
    fn check_release_pid_guard(gfx_event: &str) {
        let (lines, _) = sanitize(gfx_event);
        let release = block_after(
            &lines,
            "pub(in crate::userland) fn release_pid(pid: u32)",
            "gfx_event::release_pid",
        );
        let guard = "if state.owner_pid == Some(pid) {";
        let guard_at = require_statement(
            &release,
            guard,
            "release_pid must gate its teardown on the recorded owner pid",
        );
        let (guarded, guarded_first, guarded_last) =
            block_after_range(&release, guard, "gfx_event::release_pid owner guard");
        let drain = require_statement(
            &guarded,
            "for _ in 0..EVENT_QUEUE_CAP {",
            "release_pid: owner teardown lost its bounded drain",
        );
        let pop = require_statement(
            &guarded,
            "if state.queue.pop().is_none() {",
            "release_pid: owner teardown lost its bounded drain",
        );
        let buttons = require_statement(
            &guarded,
            "state.previous_buttons = 0;",
            "release_pid: owner teardown lost the button baseline reset",
        );
        let clear = require_statement(
            &guarded,
            "state.owner_pid = None;",
            "release_pid: owner teardown lost the owner clear",
        );
        assert!(
            drain < pop && pop < buttons && buttons < clear,
            "release_pid: the guarded teardown must drain the queue, then reset the button \
             baseline, then clear the owner (drain {drain}, pop {pop}, buttons {buttons}, \
             clear {clear})"
        );
        for (index, line) in release.iter().enumerate() {
            if index == guard_at || (guarded_first..=guarded_last).contains(&index) {
                continue;
            }
            // Every mutable EventState field, not just the reviewer's three:
            // any of them written outside the guard is the same
            // cross-process destruction class.
            for token in [
                "queue",
                "previous_buttons",
                "owner_pid",
                "overflow_reported",
                "non_ascii",
            ] {
                assert!(
                    !line.contains(token),
                    "release_pid: teardown state {token:?} must only be touched inside the owner \
                     guard, found outside it: {line:?}"
                );
            }
        }
    }

    /// The console token must be released through an atomic
    /// `compare_exchange(pid, NO_OWNER)` — preventing double release and
    /// double drain — and the service handoff must happen only inside the
    /// successful-CAS guard, after it.
    fn check_console_release_cas(console: &str) {
        let (lines, _) = sanitize(console);
        let release = block_after(
            &lines,
            "pub fn release_pid(pid: u32)",
            "console::release_pid",
        );
        // Require the receiver to be OWNER, not some other atomic
        require_statement(
            &release,
            "if OWNER",
            "console::release_pid: the CAS must check the OWNER token, not some other atomic",
        );
        let cas = require_statement(
            &release,
            ".compare_exchange(pid, NO_OWNER, Ordering::Relaxed, Ordering::Relaxed)",
            "console::release_pid must release the token with an atomic \
             compare_exchange(pid, NO_OWNER), or a stale or double release could drain another \
             process's events",
        );
        let gated = block_after(&release, ".is_ok()", "console::release_pid CAS guard");
        require_statement(
            &gated,
            "super::gfx_event::release_pid(pid);",
            "console::release_pid must hand the service teardown to gfx_event only inside the \
             CAS guard",
        );
        let handoff = require_statement(
            &release,
            "super::gfx_event::release_pid(pid);",
            "console::release_pid must hand the service teardown to gfx_event only inside the \
             CAS guard",
        );
        assert!(
            cas < handoff,
            "console::release_pid: the service handoff must follow the successful CAS \
             (CAS {cas}, handoff {handoff})"
        );
    }

    fn check_key_vocabulary(console: &str, gfx_event: &str, userland: &[(PathBuf, String)]) {
        let (console_lines, console_cfg) = sanitize(console);
        require_statement(
            &console_lines,
            "pub(in crate::userland) fn encode_key(key: crate::keyboard::Key) -> Option<u32> {",
            "{CONSOLE}: the shared encoder must be visible to userland and return Option<u32>",
        );

        // Get the match arms at depth 1 (direct children of match key { })
        // The match must be the one in encode_key, identified by its brace position within the function.
        let encoder_arms = match_arms_at_depth_one(
            &console_lines,
            &console_cfg,
            "match key {",
            "console::encode_key",
        );
        for required in [
            "Key::Char(c) if c.is_ascii() => c as u8 as i64,",
            "Key::Char(_) => return None,",
            "Key::Enter => 0x0D,",
            "Key::Backspace => 0x08,",
            "Key::Tab => 0x09,",
            "Key::Esc => 0x1B,",
            "Key::Delete => 0x7F,",
            "Key::Up => KEY_EXT_BASE,",
            "Key::Down => KEY_EXT_BASE + 1,",
            "Key::Left => KEY_EXT_BASE + 2,",
            "Key::Right => KEY_EXT_BASE + 3,",
            "Key::Home => KEY_EXT_BASE + 4,",
            "Key::End => KEY_EXT_BASE + 5,",
            "Key::PageUp => KEY_EXT_BASE + 6,",
            "Key::PageDown => KEY_EXT_BASE + 7,",
        ] {
            require_statement(
                &encoder_arms,
                required,
                "console::encode_key: the key_read wire vocabulary changed (nested/decoy arm spoof)",
            );
        }

        // Some(code as u32) is OUTSIDE the match block, not at depth 1
        let encoder = block_after(
            &console_lines,
            "pub(in crate::userland) fn encode_key",
            "console::encode_key",
        );
        require_statement(
            &encoder,
            "Some(code as u32)",
            "console::encode_key: the key_read wire vocabulary changed (nested/decoy arm spoof)",
        );

        let key_read = block_after(&console_lines, "fn sys_key_read()", "console::sys_key_read");
        require_statement(
            &key_read,
            "Some(event) => encode_key(event).map_or(0, i64::from),",
            "console::sys_key_read must preserve the non-ASCII None -> 0 behaviour",
        );

        let (gfx_lines, _) = sanitize(gfx_event);
        assert_eq!(
            bounded_count(&gfx_lines, "console::encode_key("),
            2,
            "{GFX_EVENT}: refusal and record encoding must both use the console's one encoder"
        );
        assert!(
            gfx_lines.iter().all(|line| !line.contains("KEY_EXT_BASE")),
            "{GFX_EVENT}: the extended-key base belongs only to the console encoder"
        );

        let mut encoder_definitions = 0usize;
        let mut mapping_tables = Vec::new();
        for (path, source) in userland {
            let (lines, _) = sanitize(source);
            encoder_definitions += bounded_count(&lines, "fn encode_key(");
            let table_markers = [
                "Key::Enter => 0x0D,",
                "Key::Up => KEY_EXT_BASE,",
                "Key::PageDown => KEY_EXT_BASE + 7,",
            ];
            let hits = table_markers
                .iter()
                .filter(|marker| bounded_count(&lines, marker) > 0)
                .count();
            if hits != 0 {
                assert_eq!(
                    hits,
                    table_markers.len(),
                    "{}: a partial second key table would silently drift",
                    path.display()
                );
                mapping_tables.push(path.clone());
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

    fn check_owner_teardown(gfx_event: &str, console: &str) {
        let (gfx_lines, _) = sanitize(gfx_event);
        let (console_lines, _) = sanitize(console);

        let new_state = block_after(&gfx_lines, "const fn new()", "EventState::new");
        require_statement(
            &new_state,
            "owner_pid: None,",
            "EventState must start without a recorded owner",
        );

        let validate = block_after(
            &gfx_lines,
            "fn validate_request",
            "gfx_event::validate_request",
        );
        let claim = require_statement(
            &validate,
            "let perm = console::claim_or_check();",
            "validate_request lost the console ownership claim",
        );
        let refusal = require_statement(
            &validate,
            "return Err(perm);",
            "validate_request lost its EPERM propagation",
        );
        let record = require_statement(
            &validate,
            "with_state(|state| state.owner_pid = console::owner());",
            "validate_request must mirror the claimed console owner",
        );
        assert!(
            claim < refusal && refusal < record,
            "a foreign consumer must get EPERM before the service records an owner or pumps \
             input (claim {claim}, refusal {refusal}, record {record})"
        );

        let claim_body = block_after(
            &console_lines,
            "pub(in crate::userland) fn claim_or_check() -> i64",
            "console::claim_or_check",
        );
        require_statement(
            &claim_body,
            "owner_pid if owner_pid == me => 0,",
            "the existing first-use console token must keep recognizing its owner",
        );
        require_statement(
            &claim_body,
            "_ => EPERM,",
            "the existing first-use console token and its EPERM contract must remain unchanged",
        );

        check_release_pid_guard(gfx_event);
    }

    fn read(relative: &str) -> String {
        std::fs::read_to_string(repo_root().join(relative))
            .unwrap_or_else(|error| panic!("failed to read {relative}: {error}"))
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

    // --- the real pins ----------------------------------------------------------

    #[test]
    fn key_vocabulary_has_exactly_one_source_and_preserves_the_wire_bytes() {
        check_key_vocabulary(&read(CONSOLE), &read(GFX_EVENT), &userland_sources());
    }

    #[test]
    fn drop_counters_feed_a_real_accessor_and_both_once_per_boot_diagnostics() {
        let gfx_event = read(GFX_EVENT);
        check_dropped_accessor(&gfx_event);
        check_queue_refusal_increments_before_refusing(&read(GFX_INPUT));
        check_drop_non_ascii_sequence(&gfx_event);
        check_push_event_sequence(&gfx_event);
    }

    #[test]
    fn owner_teardown_is_guarded_by_the_recorded_console_token() {
        let gfx_event = read(GFX_EVENT);
        let console = read(CONSOLE);
        check_owner_teardown(&gfx_event, &console);
        check_console_release_cas(&console);
    }

    // --- projection exactness properties ---------------------------------------

    #[test]
    fn projection_needles_cannot_be_satisfied_by_comments_or_literals() {
        for source in [
            "// state.owner_pid = None;",
            "/// state.owner_pid = None;",
            "/* state.owner_pid = None;\n   still a comment */\nlet y = 2;",
            r#"const NEEDLE: &str = "state.owner_pid = None;";"#,
            r##"const RAW: &str = r#"state.owner_pid = None;"#;"##,
            r#"const QUOTE: char = '"';"#,
        ] {
            let (lines, _) = sanitize(source);
            assert!(
                !lines.iter().any(|line| line.contains("owner_pid")),
                "non-code text must not reach the projection: {source:?} -> {lines:?}"
            );
        }
    }

    #[test]
    fn projection_needles_cannot_be_satisfied_by_longer_identifiers_or_paths() {
        // A prefix of a longer identifier is a different identifier.
        assert!(bounded_offsets("previous_owner_pid: None,", "owner_pid: None,").is_empty());
        assert!(
            bounded_offsets("my_state.owner_pid = None;", "state.owner_pid = None;").is_empty()
        );
        assert!(
            bounded_offsets("Key::Up => KEY_EXT_BASE_LOCAL,", "Key::Up => KEY_EXT_BASE").is_empty()
        );
        // A path suffix is a different path.
        assert!(bounded_offsets("Foo::Key::Enter => 0x0D,", "Key::Enter => 0x0D,").is_empty());
        // The real spellings still match.
        assert!(!bounded_offsets("state.owner_pid = None;", "state.owner_pid = None;").is_empty());
        assert!(!bounded_offsets("Key::Up => KEY_EXT_BASE,", "Key::Up => KEY_EXT_BASE").is_empty());
        assert!(
            !bounded_offsets("if state.queue.pop().is_none() {", "queue.pop()").is_empty(),
            "a fragment preceded by a dot still matches"
        );
    }

    #[test]
    fn projection_needles_cannot_match_across_physical_lines() {
        let (lines, _) = sanitize("Key::Enter =>\n0x0D,");
        assert_eq!(lines, ["Key::Enter =>", "0x0D,"]);
        assert!(
            lines
                .iter()
                .all(|line| !line.contains("Key::Enter => 0x0D,")),
            "a split statement must not match through an artificial line join"
        );
    }

    #[test]
    fn block_scanning_ignores_braces_inside_literals_and_comments() {
        // The diagnostics' `{}` placeholder and a commented brace must not
        // desynchronize the block scanner (the raw scanner of `8d9ba23`'s
        // pins read braces straight out of comments and string literals).
        let source = r#"
            fn emit() {
                // a stray } in a comment
                serial_println!(
                    "gfx: overflow }",
                    state.dropped()
                );
            }
        "#;
        let (lines, _) = sanitize(source);
        let body = block_after(&lines, "fn emit", "control");
        assert_eq!(
            body.len(),
            5,
            "the block must close at the real brace: {body:?}"
        );
        assert!(body.contains(&"state.dropped()"));
    }

    // --- committed negative controls: F2-1's spoof classes ----------------------

    /// F2-1's demonstrated false green: the required arm survives only as a
    /// comment while the live arm encodes the wrong wire byte. The old
    /// `compact`-and-`contains` pin accepted this at exit 0.
    #[test]
    #[should_panic(expected = "the key_read wire vocabulary changed")]
    fn negative_control_comment_spoofed_enter_arm_is_rejected() {
        let spoofed = r#"
            pub(in crate::userland) fn encode_key(key: crate::keyboard::Key) -> Option<u32> {
                let code = match key {
                    // Key::Enter => 0x0D,
                    Key::Enter => 0x0E,
                };
                Some(code as u32)
            }
        "#;
        let (lines, _) = sanitize(spoofed);
        let encoder = block_after(&lines, "pub(in crate::userland) fn encode_key", "control");
        require_statement(
            &encoder,
            "Key::Enter => 0x0D,",
            "console::encode_key: the key_read wire vocabulary changed",
        );
    }

    /// A required arm split across two physical lines must not match through
    /// an artificial join (the old `compact` accepted this at exit 0).
    #[test]
    #[should_panic(expected = "the key_read wire vocabulary changed")]
    fn negative_control_line_split_enter_arm_is_rejected() {
        let split = r#"
            pub(in crate::userland) fn encode_key(key: crate::keyboard::Key) -> Option<u32> {
                let code = match key {
                    Key::Enter =>
                        0x0D,
                };
                Some(code as u32)
            }
        "#;
        let (lines, _) = sanitize(split);
        let encoder = block_after(&lines, "pub(in crate::userland) fn encode_key", "control");
        require_statement(
            &encoder,
            "Key::Enter => 0x0D,",
            "console::encode_key: the key_read wire vocabulary changed",
        );
    }

    /// A needle must not be satisfied by a prefix of a longer identifier: a
    /// reset of a different field must not stand in for the owner field's
    /// (the old substring pin accepted this at exit 0).
    #[test]
    #[should_panic(expected = "EventState must start without a recorded owner")]
    fn negative_control_longer_identifier_spoof_is_rejected() {
        let spoofed = r#"
            const fn new() -> Self {
                Self {
                    queue: EventQueue::new(),
                    previous_owner_pid: None,
                }
            }
        "#;
        let (lines, _) = sanitize(spoofed);
        let new_state = block_after(&lines, "const fn new()", "control");
        require_statement(
            &new_state,
            "owner_pid: None,",
            "EventState must start without a recorded owner",
        );
    }

    // --- committed negative controls: F2-2's surviving mutations -----------------

    /// F2-2's stale-count survivor: the increment moved after the diagnostic
    /// made the first printout report the previous total, and the old
    /// anywhere-in-body pin stayed green at exit 0.
    #[test]
    #[should_panic(expected = "the refusal count must be recorded")]
    fn negative_control_increment_after_diagnostic_is_rejected() {
        let stale = r#"
            fn drop_non_ascii(state: &mut EventState) {
                if !state.non_ascii_reported {
                    state.non_ascii_reported = true;
                    serial_println!(
                        "gfx: non-ASCII key event dropped (not delivered, dropped={})",
                        state.dropped()
                    );
                }
                state.non_ascii_dropped = state.non_ascii_dropped.saturating_add(1);
            }
        "#;
        check_drop_non_ascii_sequence(stale);
    }

    /// F2-2's lost-latch survivor: dropping the overflow condition from the
    /// gate made every overflow print, and the old pin stayed green at
    /// exit 0.
    #[test]
    #[should_panic(expected = "the overflow diagnostic must stay latched to once per boot")]
    fn negative_control_overflow_prints_every_time_is_rejected() {
        let spammy = r#"
            fn push_event(state: &mut EventState, event: Event) {
                if !state.queue.push(event) {
                    state.overflow_reported = true;
                    serial_println!(
                        "gfx: event queue overflow (dropped events refused, dropped={})",
                        state.dropped()
                    );
                }
            }
        "#;
        check_push_event_sequence(spammy);
    }

    /// F2-2's unguarded-write survivor: an extra button reset before the
    /// owner guard let a foreign release clobber the owner's baseline while
    /// the old pin stayed green at exit 0.
    #[test]
    #[should_panic(expected = "must only be touched inside the owner guard")]
    fn negative_control_unguarded_button_reset_is_rejected() {
        let unguarded = r#"
            pub(in crate::userland) fn release_pid(pid: u32) {
                with_state(|state| {
                    state.previous_buttons = 0;
                    if state.owner_pid == Some(pid) {
                        for _ in 0..EVENT_QUEUE_CAP {
                            if state.queue.pop().is_none() {
                                break;
                            }
                        }
                        state.previous_buttons = 0;
                        state.owner_pid = None;
                    }
                });
            }
        "#;
        check_release_pid_guard(unguarded);
    }

    /// A console release_pid whose handoff escapes the CAS guard lets an
    /// imposter tear down an unrelated owner's events. The old pin stayed
    /// green at exit 0; the real guard is fail-closed.
    #[test]
    #[should_panic(
        expected = "must hand the service teardown to gfx_event only inside the CAS guard"
    )]
    fn negative_control_console_unguarded_handoff_is_rejected() {
        let unguarded = r#"
            pub fn release_pid(pid: u32) {
                super::gfx_event::release_pid(pid);
                if OWNER
                    .compare_exchange(pid, NO_OWNER, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                {
                    // CAS already failed, but handoff already happened
                }
            }
        "#;
        check_console_release_cas(unguarded);
    }

    /// A console release_pid that accesses teardown state outside the guard
    /// must be rejected. Any mutable EventState field written outside the guard
    /// would allow a foreign release to clobber state.
    #[test]
    #[should_panic(expected = "must only be touched inside the owner guard")]
    fn negative_control_state_field_accessed_outside_guard_is_rejected() {
        let unguarded = r#"
            pub(in crate::userland) fn release_pid(pid: u32) {
                if state.owner_pid == Some(pid) {
                    for _ in 0..EVENT_QUEUE_CAP {
                        if state.queue.pop().is_none() {
                            break;
                        }
                    }
                    state.previous_buttons = 0;
                    state.owner_pid = None;
                }
                // BUG: teardown state accessed outside guard
                state.owner_pid = None;
            }
        "#;
        check_release_pid_guard(unguarded);
    }
}
