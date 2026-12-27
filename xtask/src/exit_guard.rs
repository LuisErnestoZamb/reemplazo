//! Host-side **textual** guard for the `Exited` publication invariant
//! (UAL-4b F3-1).
//!
//! `sched::publish_exited` must be the only publication site in
//! `kernel/src`, and it must call `mm::teardown_pid` **before** publishing:
//! the surface registry's lazy dead-owner prune (`gfx_surface::prune_dead`)
//! keys on `sched::process_is_live`, so a tombstone published without the
//! drain would leave a stale translation onto frames that prune can free.
//!
//! **Exactly what this proves.** Over the comment/literal-stripped kernel
//! source, there is exactly one declaration of the `Exited` variant, no
//! aliased or bare mention of it, and exactly one non-read `State::Exited`
//! mention. That mention is a plain assignment to a `.state` field inside
//! `publish_exited`, with `teardown_pid(` before it. Comparisons, match-arm
//! patterns, struct-literal fields and `matches!` arguments are reads and
//! are exempt. A plain `=` assignment and a compound assignment (`+=`,
//! `&=`, `<<=`, …) *write* the value, so they are candidates, not reads —
//! except when the value is the left operand of a comparison, because a
//! comparison binds tighter than `=` (`let c = State::Exited == x;` reads
//! the value). A second value mention is deliberately loud even when it is
//! only a local binding: a textual guard cannot prove that the binding is
//! benign, so the variant may only be mentioned in the drained publication.
//!
//! **How a match-arm pattern is recognized.** For every `match` block the
//! guard computes the *region* of each arm's pattern — the text between the
//! arm's start and that arm's `=>` — and exempts a mention only when it
//! lies inside such a region. A mention in an arm's *body* (the shape a
//! publication takes, directly or through a helper call) is therefore a
//! candidate, not a read. The `matches!` exemption is bounded to the macro
//! invocation: an invocation whose `(` never closes grants no exemption at
//! all, so malformed input cannot swallow the rest of the file.
//!
//! **What this does not prove.** This is neither compiler enforcement nor
//! data-flow analysis. A sufficiently indirect publication that never makes
//! another non-read `State::Exited` mention could still evade the scan. The
//! durable fix is to move `Process`/`State` into `sched.rs`, or to make
//! `Process::state` private to `process.rs` with its write path in
//! `sched.rs`, so the compiler enforces the ownership boundary. That
//! follow-up is recorded in
//! `docs/agent-briefs/10-ual4b-f3-remediation.md` §9.4.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    /// Walked recursively, in sorted order, refusing symlinks. The scope is
    /// the whole kernel: privacy of a scheduler accessor is not part of the
    /// guard's safety argument.
    const KERNEL_DIR: &str = "kernel/src";
    /// The one function allowed to publish `State::Exited`.
    const HELPER: &str = "publish_exited";
    /// The drain that must precede the publication inside the helper.
    const DRAIN: &str = "teardown_pid(";
    /// The value whose every code-only mention is classified.
    const VARIANT: &str = "Exited";
    /// The only accepted qualification of the value.
    const PUBLICATION: &str = "State::Exited";

    // --- the walker ---------------------------------------------------------

    fn collect_rust_files(directory: &Path, files: &mut Vec<PathBuf>) {
        let mut entries = std::fs::read_dir(directory)
            .unwrap_or_else(|error| panic!("failed to list {}: {error}", directory.display()))
            .map(|entry| {
                entry.unwrap_or_else(|error| {
                    panic!("failed to list {}: {error}", directory.display())
                })
            })
            .collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.path());
        for entry in entries {
            let path = entry.path();
            let file_type = entry
                .file_type()
                .unwrap_or_else(|error| panic!("failed to inspect {}: {error}", path.display()));
            assert!(
                !file_type.is_symlink(),
                "refusing to follow symbolic link {} while walking {KERNEL_DIR}; use regular files inside the kernel tree",
                path.display()
            );
            if file_type.is_dir() {
                collect_rust_files(&path, files);
            } else if file_type.is_file()
                && path.extension().is_some_and(|extension| extension == "rs")
            {
                files.push(path);
            }
        }
    }

    // --- comment/literal-stripping normalizer --------------------------------

    /// `'` at `at` starts a char literal unless it is a lifetime (`'a`,
    /// `'static`): identifier-like content that is not immediately closed.
    fn is_char_literal(chars: &[char], at: usize) -> bool {
        let Some(&first) = chars.get(at + 1) else {
            return false;
        };
        first == '\\' || chars.get(at + 2) == Some(&'\'')
    }

    /// Hash count of the raw-string prefix `r#"…"#` (or `r"…"`) at `at`.
    fn raw_string_hashes(chars: &[char], at: usize) -> Option<usize> {
        if chars.get(at) != Some(&'r') {
            return None;
        }
        let mut hashes = 0;
        while chars.get(at + 1 + hashes) == Some(&'#') {
            hashes += 1;
        }
        (chars.get(at + 1 + hashes) == Some(&'"')).then_some(hashes)
    }

    /// Index just past the closing `"` + hashes of the raw string at `at`
    /// (which names the `r`); the rest of the input when unterminated.
    fn skip_raw_string(chars: &[char], at: usize, hashes: usize) -> usize {
        let mut i = at + 1 + hashes + 1;
        while i < chars.len() {
            if chars[i] == '"' {
                let mut seen = 0;
                while seen < hashes && chars.get(i + 1 + seen) == Some(&'#') {
                    seen += 1;
                }
                if seen == hashes {
                    return i + 1 + hashes;
                }
            }
            i += 1;
        }
        chars.len()
    }

    /// Index just past the closing quote of the string/char literal opening
    /// at `at`; the rest of the input when unterminated.
    fn skip_quoted(chars: &[char], at: usize, quote: char) -> usize {
        let mut i = at + 1;
        while i < chars.len() {
            match chars[i] {
                '\\' => i += 2,
                c if c == quote => return i + 1,
                _ => i += 1,
            }
        }
        chars.len()
    }

    /// Strip `//` and nested `/* */` comments and empty the contents of
    /// string, raw-string and char literals, keeping every newline (and the
    /// quote delimiters) so brace matching and line numbers stay meaningful.
    /// What is left is code only: a pattern match below can never fire inside
    /// a comment or a literal.
    fn normalize(source: &str) -> String {
        let chars: Vec<char> = source.chars().collect();
        let mut out = String::with_capacity(source.len());
        let mut i = 0;
        let mut block_depth = 0usize;
        while i < chars.len() {
            let c = chars[i];
            if block_depth > 0 {
                if c == '*' && chars.get(i + 1) == Some(&'/') {
                    block_depth -= 1;
                    i += 2;
                } else {
                    if c == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                continue;
            }
            match c {
                '/' if chars.get(i + 1) == Some(&'/') => {
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                }
                '/' if chars.get(i + 1) == Some(&'*') => {
                    block_depth = 1;
                    i += 2;
                }
                'r' if raw_string_hashes(&chars, i).is_some() => {
                    let hashes = raw_string_hashes(&chars, i).unwrap_or_default();
                    i = skip_raw_string(&chars, i, hashes);
                    out.push('r');
                    for _ in 0..hashes {
                        out.push('#');
                    }
                    out.push('"');
                }
                '"' => {
                    i = skip_quoted(&chars, i, '"');
                    out.push('"');
                }
                '\'' if is_char_literal(&chars, i) => {
                    i = skip_quoted(&chars, i, '\'');
                    out.push('\'');
                }
                _ => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        out
    }

    // --- value-mention detection ----------------------------------------------

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum MentionKind {
        VariantDeclaration,
        Qualified,
        Aliased,
        Bare,
    }

    #[derive(Debug)]
    struct Mention {
        /// The `E` in `Exited`.
        at: usize,
        /// The first token of the whole value path (`crate` in
        /// `crate::…::State::Exited`), or `at` for a bare mention.
        path_start: usize,
        /// The path segment immediately before `Exited`, if any.
        qualifier: Option<String>,
        kind: MentionKind,
    }

    fn is_ident(c: char) -> bool {
        c == '_' || c.is_alphanumeric()
    }

    fn token_at(chars: &[char], at: usize, token: &str) -> bool {
        let token: Vec<char> = token.chars().collect();
        chars.get(at..at + token.len()) == Some(token.as_slice())
            && (at == 0 || !is_ident(chars[at - 1]))
            && chars.get(at + token.len()).is_none_or(|&c| !is_ident(c))
    }

    fn prev_non_ws(chars: &[char], from: usize) -> Option<usize> {
        (0..from).rev().find(|&i| !chars[i].is_whitespace())
    }

    fn next_non_ws(chars: &[char], from: usize) -> Option<usize> {
        (from..chars.len()).find(|&i| !chars[i].is_whitespace())
    }

    /// The identifier immediately before a `::` at `at`, returned with its
    /// start and end. Single colons (struct fields and type annotations) do
    /// not qualify as a path separator.
    fn path_segment_before(chars: &[char], at: usize) -> Option<(usize, usize)> {
        let second_colon = prev_non_ws(chars, at)?;
        if chars[second_colon] != ':' {
            return None;
        }
        let first_colon = prev_non_ws(chars, second_colon)?;
        if chars[first_colon] != ':' {
            return None;
        }
        let end = prev_non_ws(chars, first_colon)?;
        if !is_ident(chars[end]) {
            return None;
        }
        let mut begin = end;
        while begin > 0 && is_ident(chars[begin - 1]) {
            begin -= 1;
        }
        Some((begin, end))
    }

    /// Body spans of every `enum State` in one normalized file. Locating the
    /// declaration is mandatory: without it a bare `Exited` cannot be
    /// distinguished from the variant declaration, so the caller fails closed.
    fn state_enum_bodies(chars: &[char], file: &str) -> Result<Vec<(usize, usize)>, String> {
        let mut bodies = Vec::new();
        for at in 0..chars.len() {
            if !token_at(chars, at, "enum") {
                continue;
            }
            let Some(state) = next_non_ws(chars, at + "enum".len()) else {
                continue;
            };
            if !token_at(chars, state, "State") {
                continue;
            }
            let Some(open) = body_opening_brace(chars, state + "State".len()) else {
                return Err(format!("{file}: `enum State` has no opening brace"));
            };
            let Some(close) = matching_brace(chars, open) else {
                return Err(format!("{file}: `enum State` braces do not balance"));
            };
            bodies.push((open + 1, close));
        }
        Ok(bodies)
    }

    /// Every token `Exited`, classified by its *value path* rather than by
    /// the spelling of an assignment around it.
    fn exited_mentions(chars: &[char], state_enums: &[(usize, usize)]) -> Vec<Mention> {
        let mut mentions = Vec::new();
        for at in 0..chars.len() {
            if !token_at(chars, at, VARIANT) {
                continue;
            }
            if let Some((qualifier_start, qualifier_end)) = path_segment_before(chars, at) {
                let qualifier: String = chars[qualifier_start..=qualifier_end].iter().collect();
                let mut path_start = qualifier_start;
                let mut before = qualifier_start;
                while let Some((start, _)) = path_segment_before(chars, before) {
                    path_start = start;
                    before = start;
                }
                let kind = if qualifier == "State" {
                    MentionKind::Qualified
                } else {
                    MentionKind::Aliased
                };
                mentions.push(Mention {
                    at,
                    path_start,
                    qualifier: Some(qualifier),
                    kind,
                });
            } else {
                let kind = if state_enums
                    .iter()
                    .any(|&(start, end)| at >= start && at < end)
                {
                    MentionKind::VariantDeclaration
                } else {
                    MentionKind::Bare
                };
                mentions.push(Mention {
                    at,
                    path_start: at,
                    qualifier: None,
                    kind,
                });
            }
        }
        mentions
    }

    /// Body spans of `matches!(…)` invocations. Any value mention in this
    /// macro is a pattern/read, never a publication.
    ///
    /// The scan is bounded to the invocation (see
    /// `matching_macro_delimiter`): an invocation whose `(` never closes
    /// grants **no** exemption, so a malformed macro cannot swallow the
    /// rest of the file.
    fn matches_macro_bodies(chars: &[char]) -> Vec<(usize, usize)> {
        let mut bodies = Vec::new();
        for at in 0..chars.len() {
            if !token_at(chars, at, "matches") {
                continue;
            }
            let Some(bang) = next_non_ws(chars, at + "matches".len()) else {
                continue;
            };
            if chars[bang] != '!' {
                continue;
            }
            let Some(open) = next_non_ws(chars, bang + 1) else {
                continue;
            };
            if chars[open] != '(' {
                continue;
            }
            if let Some(close) = matching_macro_delimiter(chars, open) {
                bodies.push((open + 1, close));
            }
        }
        bodies
    }

    /// Close index of the `matches!(…)` invocation whose `(` is at `open`.
    ///
    /// `normalize` has already removed string, raw-string and char-literal
    /// contents, so delimiters in literals cannot affect the balance; the
    /// remaining quote characters are only markers (or lifetime
    /// apostrophes), not nesting syntax.
    ///
    /// The scan is **bounded to the invocation**. While the macro's own `(`
    /// is still open, a top-level `;` or a `}` that closes an enclosing
    /// block means the invocation never closed. Such input cannot compile;
    /// the guard then refuses to exempt the region (`None`) instead of
    /// swallowing everything in between — a fail-closed refusal, never a
    /// silent skip.
    fn matching_macro_delimiter(chars: &[char], open: usize) -> Option<usize> {
        if chars.get(open) != Some(&'(') {
            return None;
        }
        let mut parens = 0usize;
        let mut brackets = 0usize;
        let mut braces = 0usize;
        for (at, &c) in chars.iter().enumerate().skip(open) {
            match c {
                '(' => parens += 1,
                ')' => {
                    if parens == 1 && brackets == 0 && braces == 0 {
                        return Some(at);
                    }
                    parens = parens.checked_sub(1)?;
                }
                '[' => brackets += 1,
                ']' => brackets = brackets.checked_sub(1)?,
                '{' => braces += 1,
                '}' => {
                    // A `}` that closes an enclosing block while the macro's
                    // `(` is still open: the invocation never closed.
                    if braces == 0 {
                        return None;
                    }
                    braces -= 1;
                }
                ';' if parens == 1 && brackets == 0 && braces == 0 => return None,
                _ => {}
            }
        }
        None
    }

    fn operator_before(chars: &[char], from: usize) -> String {
        let Some(end) = prev_non_ws(chars, from) else {
            return String::new();
        };
        let mut begin = end;
        while begin > 0 && "=!<>.+-*/%&|^".contains(chars[begin - 1]) {
            begin -= 1;
        }
        if "=!<>.+-*/%&|^".contains(chars[end]) {
            chars[begin..=end].iter().collect()
        } else {
            String::new()
        }
    }

    fn operator_after(chars: &[char], from: usize) -> String {
        let Some(begin) = next_non_ws(chars, from) else {
            return String::new();
        };
        let mut end = begin;
        while end + 1 < chars.len() && "=!<>.+-*/%&|^".contains(chars[end + 1]) {
            end += 1;
        }
        if "=!<>.+-*/%&|^".contains(chars[begin]) {
            chars[begin..=end].iter().collect()
        } else {
            String::new()
        }
    }

    fn is_comparison(operator: &str) -> bool {
        ["==", "!=", "<=", ">=", "..=", "<", ">"].contains(&operator)
    }

    /// `state: State::Exited` constructs a `Process`; it does not install
    /// that value in the scheduler table (`spawn` builds PCBs internally).
    fn is_struct_literal_field(chars: &[char], path_start: usize) -> bool {
        let Some(colon) = prev_non_ws(chars, path_start) else {
            return false;
        };
        if chars[colon] != ':'
            || prev_non_ws(chars, colon).is_some_and(|before| chars[before] == ':')
        {
            return false;
        }
        let Some(end) = prev_non_ws(chars, colon) else {
            return false;
        };
        if !is_ident(chars[end]) {
            return false;
        }
        let mut begin = end;
        while begin > 0 && is_ident(chars[begin - 1]) {
            begin -= 1;
        }
        chars[begin..=end].iter().collect::<String>() == "state"
    }

    /// Regions of the match-arm *patterns* in one normalized file.
    ///
    /// A region is the source span of one arm's pattern: the text between
    /// the arm's start and that arm's `=>`. A value mention inside a region
    /// is a pattern — a read. A mention in an arm's *body* lies in no
    /// region, so it is a candidate.
    ///
    /// The walk tracks `()`/`[]`/`{}` depth inside the match block, so a
    /// `=>` that belongs to a nested match cannot end an outer arm, and an
    /// arm body — a block, an `if`/`else` chain or a nested match — cannot
    /// leak into the next arm's pattern. A `,` alone is not the arm
    /// separator (it also occurs inside tuple patterns and inside call
    /// arguments); the separator is the depth-zero `,` that follows the
    /// body, or the end of a block body.
    fn match_arm_pattern_regions(
        chars: &[char],
        file: &str,
    ) -> Result<Vec<(usize, usize)>, String> {
        let mut regions = Vec::new();
        let mut from = 0usize;
        while let Some(at) = find_sub(chars, from, "match") {
            from = at + 1;
            // `matches!` is already rejected by the token check below, but a
            // `match!` macro and a raw `r#match` are not match expressions.
            if next_non_ws(chars, at + "match".len()).is_some_and(|bang| chars[bang] == '!')
                || prev_non_ws(chars, at).is_some_and(|hash| chars[hash] == '#')
            {
                continue;
            }
            if !token_at(chars, at, "match") {
                continue;
            }
            let Some(open) = body_opening_brace(chars, at) else {
                return Err(format!("{file}: a `match` expression has no opening brace"));
            };
            let Some(close) = matching_brace(chars, open) else {
                return Err(format!("{file}: a `match` block's braces do not balance"));
            };
            let mut pattern_start = open + 1;
            let mut in_body = false;
            let mut parens = 0usize;
            let mut brackets = 0usize;
            let mut braces = 0usize;
            let mut i = open + 1;
            while i < close {
                let c = chars[i];
                match c {
                    '(' => parens += 1,
                    ')' => parens = parens.saturating_sub(1),
                    '[' => brackets += 1,
                    ']' => brackets = brackets.saturating_sub(1),
                    '{' => braces += 1,
                    '}' => {
                        braces = braces.saturating_sub(1);
                        // A block body ends the arm; `if … { … } else { … }`
                        // does not, so the `else` lookahead keeps the arm.
                        if in_body && braces == 0 && parens == 0 && brackets == 0 {
                            let continues = next_non_ws(chars, i + 1)
                                .is_some_and(|next| token_at(chars, next, "else"));
                            if !continues {
                                in_body = false;
                                pattern_start = i + 1;
                            }
                        }
                    }
                    ',' if in_body && parens == 0 && brackets == 0 && braces == 0 => {
                        in_body = false;
                        pattern_start = i + 1;
                    }
                    '=' if chars.get(i + 1) == Some(&'>')
                        && !in_body
                        && parens == 0
                        && brackets == 0
                        && braces == 0 =>
                    {
                        regions.push((pattern_start, i));
                        in_body = true;
                        i += 1;
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        Ok(regions)
    }

    /// A mention is a read when it cannot write the value: a comparison, a
    /// match-arm pattern, a struct-literal field or a `matches!` argument.
    /// A plain `=` assignment and a compound assignment write the value, so
    /// they are never reads.
    fn is_read_only(
        chars: &[char],
        mention: &Mention,
        matches: &[(usize, usize)],
        patterns: &[(usize, usize)],
    ) -> bool {
        // A comparison operator binds tighter than `=`, so a value that is
        // the left operand of a comparison is read even when the whole
        // comparison is assigned: `let c = State::Exited == x;` reads the
        // value, it does not write it.
        let comparison_after = is_comparison(&operator_after(chars, mention.at + VARIANT.len()));
        // An assignment is neither a pattern nor a comparison, so a mention
        // whose immediately-preceding operator is exactly `=` writes the
        // value and is never a read.
        if operator_before(chars, mention.path_start) == "=" && !comparison_after {
            return false;
        }
        matches
            .iter()
            .any(|&(start, end)| mention.at >= start && mention.at < end)
            || is_struct_literal_field(chars, mention.path_start)
            || is_comparison(&operator_before(chars, mention.path_start))
            || comparison_after
            || patterns
                .iter()
                .any(|&(start, end)| mention.at >= start && mention.at < end)
    }

    /// The surviving candidate must still be a plain `p.state = …` (or a
    /// fully qualified value path). This rejects a renamed field and value
    /// mentions routed through a local, `mem::replace` or `ptr::write` even
    /// when they are moved into the helper itself.
    fn is_state_field_assignment(chars: &[char], mention: &Mention) -> bool {
        if operator_before(chars, mention.path_start) != "=" {
            return false;
        }
        let Some(eq) = prev_non_ws(chars, mention.path_start) else {
            return false;
        };
        let Some(end) = prev_non_ws(chars, eq) else {
            return false;
        };
        if !is_ident(chars[end]) {
            return false;
        }
        let mut begin = end;
        while begin > 0 && is_ident(chars[begin - 1]) {
            begin -= 1;
        }
        if chars[begin..=end].iter().collect::<String>() != "state" {
            return false;
        }
        prev_non_ws(chars, begin).is_some_and(|dot| {
            chars[dot] == '.' && prev_non_ws(chars, dot).is_none_or(|before| chars[before] != '.')
        })
    }

    // --- the invariant ---------------------------------------------------------

    fn find_sub(chars: &[char], from: usize, needle: &str) -> Option<usize> {
        let needle: Vec<char> = needle.chars().collect();
        if needle.is_empty() || chars.len() < needle.len() || from > chars.len() - needle.len() {
            return None;
        }
        (from..=chars.len() - needle.len()).find(|&i| chars[i..i + needle.len()] == needle[..])
    }

    fn matching_brace(chars: &[char], open: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (i, &c) in chars.iter().enumerate().skip(open) {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Index of a function body's opening brace: the first `{` after `at`
    /// that sits outside every parenthesis and bracket opened after `at`, so
    /// a braced const expression inside a parameter type (say
    /// `table: [u8; { 4 }]`) cannot be mistaken for the body.
    fn body_opening_brace(chars: &[char], at: usize) -> Option<usize> {
        let mut parens = 0i32;
        let mut brackets = 0i32;
        for (i, &c) in chars.iter().enumerate().skip(at) {
            match c {
                '(' => parens += 1,
                ')' => parens -= 1,
                '[' => brackets += 1,
                ']' => brackets -= 1,
                '{' if parens == 0 && brackets == 0 => return Some(i),
                _ => {}
            }
        }
        None
    }

    fn line_at(chars: &[char], index: usize) -> usize {
        1 + chars[..index].iter().filter(|&&c| c == '\n').count()
    }

    /// Char-offset body spans `(open_brace + 1, close_brace)` of every
    /// `fn publish_exited` definition in one normalized file.
    fn helper_bodies(chars: &[char], file: &str) -> Result<Vec<(usize, usize)>, String> {
        let mut bodies = Vec::new();
        let mut from = 0;
        while let Some(at) = find_sub(chars, from, &format!("fn {HELPER}")) {
            let Some(open) = body_opening_brace(chars, at) else {
                return Err(format!("{file}: `{HELPER}` has no opening brace"));
            };
            let Some(close) = matching_brace(chars, open) else {
                return Err(format!(
                    "{file}: `{HELPER}` braces do not balance after comment stripping"
                ));
            };
            bodies.push((open + 1, close));
            from = close + 1;
        }
        Ok(bodies)
    }

    /// The invariant, over a whole file set (`name`, `contents`) pairs:
    ///
    /// 1. exactly one `fn publish_exited` helper exists in the tree;
    /// 2. exactly one `enum State` and one `Exited` declaration exist;
    /// 3. no aliased or bare `Exited` mention exists;
    /// 4. exactly one qualified, non-read `State::Exited` candidate exists;
    /// 5. that candidate is a plain `.state` assignment inside the helper;
    /// 6. the helper calls `teardown_pid(` before the assignment.
    fn check_publication_invariant(files: &[(String, String)]) -> Result<(), String> {
        let sources: Vec<(String, Vec<char>)> = files
            .iter()
            .map(|(name, text)| (name.clone(), normalize(text).chars().collect()))
            .collect();
        let where_is = |file: usize, index: usize| -> String {
            let (name, chars) = &sources[file];
            format!("{name}:{}", line_at(chars, index))
        };

        let mut helpers: Vec<(usize, usize, usize)> = Vec::new();
        for (file, (name, chars)) in sources.iter().enumerate() {
            for (start, end) in helper_bodies(chars, name)? {
                helpers.push((file, start, end));
            }
        }
        if helpers.is_empty() {
            return Err(format!(
                "no `{HELPER}` helper found in {KERNEL_DIR}; the drain-before-publish invariant has no owner"
            ));
        }
        if helpers.len() > 1 {
            let listed = helpers
                .iter()
                .map(|&(file, start, _)| where_is(file, start))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "expected exactly one `{HELPER}` helper in {KERNEL_DIR}, found {}: {listed}",
                helpers.len()
            ));
        }
        let (helper_file, body_start, body_end) = helpers[0];

        let mut state_enums = Vec::with_capacity(sources.len());
        let mut enum_sites = Vec::new();
        for (file, (name, chars)) in sources.iter().enumerate() {
            let bodies = state_enum_bodies(chars, name)?;
            enum_sites.extend(bodies.iter().map(|&(start, _)| (file, start)));
            state_enums.push(bodies);
        }
        if enum_sites.is_empty() {
            return Err(format!(
                "no `enum State` block found in {KERNEL_DIR}; the guard cannot classify the variant declaration and must fail closed"
            ));
        }
        if enum_sites.len() > 1 {
            let listed = enum_sites
                .iter()
                .map(|&(file, at)| where_is(file, at))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "expected exactly one `enum State` block in {KERNEL_DIR}, found {}: {listed}",
                enum_sites.len()
            ));
        }

        let mut declarations = Vec::new();
        let mut sites: Vec<(usize, usize, bool)> = Vec::new();
        for (file, (name, chars)) in sources.iter().enumerate() {
            let matches = matches_macro_bodies(chars);
            let patterns = match_arm_pattern_regions(chars, name)?;
            for mention in exited_mentions(chars, &state_enums[file]) {
                match mention.kind {
                    MentionKind::VariantDeclaration => declarations.push((file, mention.at)),
                    MentionKind::Aliased => {
                        return Err(format!(
                            "the `Exited` variant is mentioned through an aliased path ({}::Exited) at {}; an alias of the enum defeats the guard",
                            mention.qualifier.as_deref().unwrap_or("?"),
                            where_is(file, mention.at),
                        ));
                    }
                    MentionKind::Bare => {
                        return Err(format!(
                            "the `Exited` variant is mentioned bare at {}; the variant may only be mentioned in the publication inside `{HELPER}`",
                            where_is(file, mention.at),
                        ));
                    }
                    MentionKind::Qualified
                        if !is_read_only(chars, &mention, &matches, &patterns) =>
                    {
                        sites.push((file, mention.at, is_state_field_assignment(chars, &mention)));
                    }
                    MentionKind::Qualified => {}
                }
            }
        }
        if declarations.len() != 1 {
            return Err(format!(
                "expected exactly one declaration of the `Exited` variant, found {}",
                declarations.len()
            ));
        }
        if sites.is_empty() {
            return Err(format!(
                "expected exactly one non-read `{PUBLICATION}` publication candidate in {KERNEL_DIR}, found 0; the helper no longer publishes, so the guard cannot enforce the drain"
            ));
        }
        if sites.len() > 1 {
            let listed = sites
                .iter()
                .map(|&(file, at, _)| where_is(file, at))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "expected exactly one non-read `{PUBLICATION}` publication candidate in {KERNEL_DIR}, found {}; every termination path must publish through `{HELPER}`: {listed}",
                sites.len()
            ));
        }
        let (site_file, site_at, plain_assignment) = sites[0];
        if site_file != helper_file || site_at < body_start || site_at >= body_end {
            return Err(format!(
                "`{PUBLICATION}` publication candidate at {} is not inside the `{HELPER}` helper (body at {}); every termination path must publish through the helper",
                where_is(site_file, site_at),
                where_is(helper_file, body_start),
            ));
        }
        if !plain_assignment {
            return Err(format!(
                "`{PUBLICATION}` at {} is not a plain `.state` assignment; every termination path must publish through `{HELPER}` without indirection",
                where_is(site_file, site_at),
            ));
        }

        let body = &sources[helper_file].1[body_start..body_end];
        let Some(drain_rel) = find_sub(body, 0, DRAIN) else {
            return Err(format!(
                "the `{HELPER}` helper at {} never calls `{DRAIN}`; publishing `Exited` without the mm drain leaks the dying process's mmap frames",
                where_is(helper_file, body_start),
            ));
        };
        let drain_at = body_start + drain_rel;
        if drain_at > site_at {
            return Err(format!(
                "`{HELPER}` at {} publishes `Exited` (line {}) before the `{DRAIN}` drain (line {}); the drain must run before the tombstone",
                where_is(helper_file, body_start),
                line_at(&sources[helper_file].1, site_at),
                line_at(&sources[helper_file].1, drain_at),
            ));
        }
        Ok(())
    }

    // --- the tests --------------------------------------------------------------

    fn synthetic(name: &str, contents: &str) -> (String, String) {
        (name.to_owned(), contents.to_owned())
    }

    const ENUM_STATE: &str = "pub enum State { Running, Exited }\n";

    fn with_state_enum(contents: &str) -> String {
        format!("{ENUM_STATE}\n{contents}")
    }

    /// A classifier-level assertion for sources that deliberately have no
    /// `enum State`: every qualified value must be a read, and no bare or
    /// aliased spelling may slip through as an apparent success.
    fn assert_only_reads(source: &str) {
        let chars = normalize(source).chars().collect::<Vec<_>>();
        let enums = state_enum_bodies(&chars, "synthetic.rs").expect("synthetic enum scan");
        let matches = matches_macro_bodies(&chars);
        let patterns =
            match_arm_pattern_regions(&chars, "synthetic.rs").expect("synthetic match scan");
        for mention in exited_mentions(&chars, &enums) {
            match mention.kind {
                MentionKind::VariantDeclaration => {}
                MentionKind::Qualified => assert!(
                    is_read_only(&chars, &mention, &matches, &patterns),
                    "a read-only source produced a publication candidate at line {}",
                    line_at(&chars, mention.at)
                ),
                MentionKind::Aliased | MentionKind::Bare => {
                    panic!("a read-only source produced a hard-error mention")
                }
            }
        }
    }

    /// The shape of the real helper, as the invariant expects it.
    const HELPER_OK: &str = "\
fn publish_exited(s: &mut Scheduler, pid: u32) {
    mm::teardown_pid(pid);
    if let Some(p) = s.proc_mut(pid) {
        p.state = State::Exited;
    }
}
";

    /// The real tree: exactly one publication, inside the drained helper.
    #[test]
    fn real_kernel_tree_publishes_exited_once_through_the_drained_helper() {
        let root = crate::repo_root();
        let directory = root.join(KERNEL_DIR);
        let mut paths = Vec::new();
        collect_rust_files(&directory, &mut paths);
        paths.sort();
        assert!(
            !paths.is_empty(),
            "no .rs files found under {KERNEL_DIR}; the walker or the kernel tree moved"
        );
        let files = paths
            .iter()
            .map(|path| {
                let name = path
                    .strip_prefix(&root)
                    .unwrap_or(path)
                    .display()
                    .to_string();
                let text = std::fs::read_to_string(path)
                    .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
                (name, text)
            })
            .collect::<Vec<_>>();
        check_publication_invariant(&files).unwrap_or_else(|error| panic!("{error}"));
    }

    /// A second `State::Exited` publication site (a termination path that
    /// skips the helper) must fail the guard.
    #[test]
    fn a_second_publication_site_fails() {
        let files = vec![
            synthetic("sched.rs", &with_state_enum(HELPER_OK)),
            synthetic(
                "other.rs",
                "fn kill_now(pid: u32) {\n    p.state = State::Exited;\n}\n",
            ),
        ];
        let error = check_publication_invariant(&files).expect_err("two sites must fail");
        assert!(
            error.contains("found 2") && error.contains(HELPER),
            "wrong diagnosis: {error}"
        );
    }

    /// Exactly one publication, but outside the helper, must fail.
    #[test]
    fn a_publication_site_outside_the_helper_fails() {
        let files = vec![synthetic(
            "sched.rs",
            &with_state_enum(
                "fn publish_exited(s: &mut Scheduler, pid: u32) {\n    mm::teardown_pid(pid);\n}\n\nfn kill_now(p: &mut Process) {\n    p.state = State::Exited;\n}\n",
            ),
        )];
        let error = check_publication_invariant(&files).expect_err("an outside site must fail");
        assert!(
            error.contains("not inside") && error.contains(HELPER),
            "wrong diagnosis: {error}"
        );
    }

    /// A helper that assigns `State::Exited` before draining must fail.
    #[test]
    fn an_assignment_before_the_drain_fails() {
        let files = vec![synthetic(
            "sched.rs",
            &with_state_enum(
                "fn publish_exited(s: &mut Scheduler, pid: u32) {\n    if let Some(p) = s.proc_mut(pid) {\n        p.state = State::Exited;\n    }\n    mm::teardown_pid(pid);\n}\n",
            ),
        )];
        let error = check_publication_invariant(&files).expect_err("a reordered drain must fail");
        assert!(
            error.contains("must run before") && error.contains(DRAIN),
            "wrong diagnosis: {error}"
        );
    }

    /// A helper that publishes with no drain at all must fail.
    #[test]
    fn a_helper_without_a_drain_fails() {
        let files = vec![synthetic(
            "sched.rs",
            &with_state_enum(
                "fn publish_exited(s: &mut Scheduler, pid: u32) {\n    if let Some(p) = s.proc_mut(pid) {\n        p.state = State::Exited;\n    }\n}\n",
            ),
        )];
        let error = check_publication_invariant(&files).expect_err("a missing drain must fail");
        assert!(
            error.contains("never calls") && error.contains(DRAIN),
            "wrong diagnosis: {error}"
        );
    }

    /// Comparisons, struct-literal fields and match arms are never
    /// publications: a source with only those passes.
    #[test]
    fn a_source_with_only_comparisons_passes() {
        let comparisons = "\
fn live(p: &Process) -> bool {
    p.state != State::Exited
}

fn done(p: &Process) -> bool {
    p.state == State::Exited
}

fn rebuilt() -> Process {
    Process { state: State::Exited, pid: 7 }
}

fn decide(p: &Process) -> u32 {
    match p.state {
        State::Exited => 1,
        _ => 0,
    }
}

fn flagged(p: &Process) -> bool {
    matches!(p.state, State::Exited)
}
";
        assert_only_reads(comparisons);
        let files = vec![
            synthetic("sched.rs", &with_state_enum(HELPER_OK)),
            synthetic("elsewhere.rs", comparisons),
        ];
        check_publication_invariant(&files).expect("comparisons are not publications");
    }

    /// Comparisons (`!=`, `==`, `<=`, `>=`, `..=`) and a struct-literal
    /// field (`state:`) are reads: they never count as a publication site.
    /// A compound assignment (`+=`) is **not** a read — it writes the
    /// value — so it is counted as a candidate.
    #[test]
    fn comparisons_never_count_as_publications_but_a_compound_assignment_does() {
        let comparisons = "\
fn operators(p: &Process) -> bool {
    let mut matched = p.state != State::Exited;
    matched &= p.state == State::Exited;
    matched &= p.state <= State::Exited;
    matched &= p.state >= State::Exited;
    let rebuilt = Process { state: State::Exited, pid: 7 };
    let ranged = p.state ..= State::Exited;
    let _ = (rebuilt, ranged);
    matched
}
";
        assert_only_reads(comparisons);
        let files = vec![
            synthetic("sched.rs", &with_state_enum(HELPER_OK)),
            synthetic("elsewhere.rs", comparisons),
        ];
        check_publication_invariant(&files).expect("comparisons are not publications");

        let compound = "\
fn bump(state: &mut State) {
    state += State::Exited;
}
";
        let files = vec![
            synthetic("sched.rs", &with_state_enum(HELPER_OK)),
            synthetic("elsewhere.rs", compound),
        ];
        let error = check_publication_invariant(&files)
            .expect_err("a compound assignment writes the value and must be counted");
        assert!(
            error.contains("found 2") && error.contains(HELPER),
            "wrong diagnosis: {error}"
        );
    }

    /// A publication inside a match arm's **expression body** is not an arm
    /// pattern: the arm's `=>` belongs to the arm, not to the mention. The
    /// arm's pattern region ends at the `=>`, so the body is a candidate.
    #[test]
    fn a_publication_in_a_match_arm_body_fails() {
        let files = vec![
            synthetic("sched.rs", &with_state_enum(HELPER_OK)),
            synthetic(
                "other.rs",
                "fn kill_now(p: &mut Process, code: u8) {\n    match code {\n        0 => p.state = State::Exited,\n        1 => {}\n        _ => {}\n    }\n}\n",
            ),
        ];
        let error = check_publication_invariant(&files)
            .expect_err("a publication in an arm body must fail");
        assert!(
            error.contains("found 2") && error.contains(HELPER),
            "wrong diagnosis: {error}"
        );
    }

    /// The same shape, but the value is routed through a helper call: the
    /// mention is an *argument*, not an arm pattern.
    #[test]
    fn a_value_routed_through_a_helper_in_a_match_arm_body_fails() {
        let files = vec![
            synthetic("sched.rs", &with_state_enum(HELPER_OK)),
            synthetic(
                "other.rs",
                "fn kill_now(p: &mut Process) -> u32 {\n    match p.state {\n        State::Ready => take(p, State::Exited),\n        _ => 0,\n    }\n}\n\nfn take(p: &mut Process, s: State) -> u32 {\n    p.state = s;\n    0\n}\n",
            ),
        ];
        let error = check_publication_invariant(&files)
            .expect_err("a helper call in an arm body must fail");
        assert!(
            error.contains("found 2") && error.contains(HELPER),
            "wrong diagnosis: {error}"
        );
    }

    /// A `matches!` macro whose `(` never closes must not swallow the rest
    /// of the file: the scanner is bounded to the macro invocation, so the
    /// malformed invocation grants no exemption at all.
    #[test]
    fn a_malformed_matches_macro_cannot_swallow_a_publication() {
        let source = "fn swallow(p: &mut Process) -> bool {\n    let _ = matches!(p.state, State::Exited\n}\nfn publication {\n    p.state = State::Exited;\n}\n)\n";
        let files = vec![
            synthetic("sched.rs", &with_state_enum(HELPER_OK)),
            synthetic("other.rs", source),
        ];
        let error = check_publication_invariant(&files)
            .expect_err("an unbalanced macro must not hide a publication");
        assert!(
            error.contains("found 3") && error.contains(HELPER),
            "wrong diagnosis: {error}"
        );
    }

    #[test]
    fn a_missing_helper_fails_closed() {
        let files = vec![synthetic("process.rs", ENUM_STATE)];
        let error = check_publication_invariant(&files).expect_err("a missing helper must fail");
        assert!(
            error.contains("no `publish_exited` helper found") && error.contains(KERNEL_DIR),
            "wrong diagnosis: {error}"
        );
    }

    #[test]
    fn two_helpers_fail_closed() {
        let files = vec![synthetic(
            "sched.rs",
            &with_state_enum(&format!("{HELPER_OK}\n{HELPER_OK}")),
        )];
        let error = check_publication_invariant(&files).expect_err("two helpers must fail");
        assert!(
            error.contains("expected exactly one `publish_exited` helper")
                && error.contains("found 2"),
            "wrong diagnosis: {error}"
        );
    }

    #[test]
    fn a_missing_state_enum_fails_closed() {
        let files = vec![synthetic("sched.rs", HELPER_OK)];
        let error = check_publication_invariant(&files).expect_err("a missing enum must fail");
        assert!(
            error.contains("no `enum State` block found") && error.contains("fail closed"),
            "wrong diagnosis: {error}"
        );
    }

    #[test]
    fn two_state_enums_fail_closed() {
        let files = vec![
            synthetic("sched.rs", &with_state_enum(HELPER_OK)),
            synthetic("other.rs", ENUM_STATE),
        ];
        let error = check_publication_invariant(&files).expect_err("two enums must fail");
        assert!(
            error.contains("expected exactly one `enum State` block") && error.contains("found 2"),
            "wrong diagnosis: {error}"
        );
    }

    #[test]
    fn the_variant_must_have_exactly_one_declaration() {
        for (declaration, found) in [
            ("pub enum State { Running }\n", "found 0"),
            ("pub enum State { Exited, Exited }\n", "found 2"),
        ] {
            let files = vec![synthetic(
                "sched.rs",
                &format!("{declaration}\n{HELPER_OK}"),
            )];
            let error = check_publication_invariant(&files)
                .expect_err("the declaration count must be enforced");
            assert!(
                error.contains("expected exactly one declaration of the `Exited` variant")
                    && error.contains(found),
                "wrong diagnosis: {error}"
            );
        }
    }

    #[test]
    fn aliased_and_bare_mentions_fail_loudly() {
        for (source, expected) in [
            (
                "fn kill_now(p: &mut Process) { p.state = S::Exited; }\n",
                "aliased path (S::Exited)",
            ),
            (
                "fn kill_now(p: &mut Process) { p.state = Exited; }\n",
                "mentioned bare",
            ),
        ] {
            let files = vec![
                synthetic("sched.rs", &with_state_enum(HELPER_OK)),
                synthetic("other.rs", source),
            ];
            let error = check_publication_invariant(&files).expect_err("the spelling must fail");
            assert!(error.contains(expected), "wrong diagnosis: {error}");
        }
    }

    #[test]
    fn every_qualified_indirection_is_a_publication_candidate() {
        for source in [
            "fn bypass(p: &mut Process) { let dead = State::Exited; p.state = dead; }\n",
            "const DEAD: State = State::Exited;\n",
            "fn bypass(p: &mut Process) { core::mem::replace(&mut p.state, State::Exited); }\n",
            "fn bypass(p: &mut Process) { core::ptr::write(&mut p.state, State::Exited); }\n",
            "fn bypass(p: &mut Process) { p.status = State::Exited; }\n",
        ] {
            let files = vec![
                synthetic("sched.rs", &with_state_enum(HELPER_OK)),
                synthetic("other.rs", source),
            ];
            let error = check_publication_invariant(&files)
                .expect_err("a second non-read value mention must fail");
            assert!(
                error.contains("found 2") && error.contains(HELPER),
                "wrong diagnosis for {source}: {error}"
            );
        }
    }

    #[test]
    fn the_only_candidate_must_be_a_plain_state_assignment() {
        let helper = "fn publish_exited(s: &mut Scheduler, pid: u32) {\n    mm::teardown_pid(pid);\n    let dead = State::Exited;\n}\n";
        let files = vec![synthetic("sched.rs", &with_state_enum(helper))];
        let error = check_publication_invariant(&files).expect_err("indirection must fail");
        assert!(
            error.contains("not a plain `.state` assignment") && error.contains(HELPER),
            "wrong diagnosis: {error}"
        );
    }

    /// A literal can never unbalance the macro scanner: `normalize` empties
    /// string, raw-string and char-literal contents, so the delimiters they
    /// contain cannot move the brace/paren depth.
    #[test]
    fn literals_cannot_unbalance_a_matches_macro() {
        let source = r#"fn probe(p: &Process) -> bool {
    let text = ") (";
    let _ = text;
    matches!((p.state, ')'), (State::Exited, ')'))
}
"#;
        assert_only_reads(source);
        let chars = normalize("(").chars().collect::<Vec<_>>();
        assert_eq!(matching_macro_delimiter(&chars, 0), None);
        let chars = normalize(r#"matches!(p.state, State::Exited)"#)
            .chars()
            .collect::<Vec<_>>();
        let open = chars
            .iter()
            .position(|&c| c == '(')
            .expect("the macro opens a parenthesis");
        assert_eq!(
            matching_macro_delimiter(&chars, open),
            Some(chars.len() - 1),
            "a literal cannot swallow the macro's closing parenthesis"
        );
    }

    /// Every legitimate read shape the guard must not flag: the two
    /// comparisons, the comparison *after* the value, a struct-literal
    /// field, a match-arm pattern (plain, with a guard and as an
    /// or-pattern), a `matches!` argument, a `use` import, a const/static
    /// whose *name* contains `Exited`, and a doc comment or string literal
    /// that mentions the value.
    #[test]
    fn legitimate_read_shapes_are_not_publications() {
        let source = "\
use crate::userland::process::State;

/// A doc comment that mentions State::Exited is not code.
const ExitedCount: u32 = 0;
static ExitedFlag: bool = false;

fn compare(p: &Process) -> bool {
    p.state == State::Exited
}

fn compare_reversed(x: State) -> bool {
    State::Exited == x
}

fn compare_assigned(x: State) -> bool {
    let c = State::Exited == x;
    c
}

fn rebuilt() -> Process {
    Process { state: State::Exited, pid: 7 }
}

fn decide(p: &Process) -> u32 {
    match p.state {
        State::Exited => 1,
        State::Exited | State::Ready => 2,
        State::Exited if p.pid == 0 => 3,
        _ => 0,
    }
}

fn flagged(p: &Process) -> bool {
    matches!(p.state, State::Exited)
}

fn text() -> &'static str {
    \"State::Exited\"
}
";
        assert_only_reads(source);
        let files = vec![
            synthetic("sched.rs", &with_state_enum(HELPER_OK)),
            synthetic("elsewhere.rs", source),
        ];
        check_publication_invariant(&files).expect("legitimate reads are not publications");
    }

    /// The surface registry's generation cap, checked textually.
    ///
    /// Limitation: this is a *substring* check, so a semantic change that
    /// preserves the substring would pass. The durable fix is to move the
    /// selection predicate into `mmpolicy` as a pure, host-tested function.
    #[test]
    fn the_real_surface_registry_wires_the_generation_cap() {
        let path = crate::repo_root().join("kernel/src/userland/gfx_surface.rs");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
        let chars = normalize(&text).chars().collect::<Vec<_>>();
        for (function, expected) in [
            (
                "retire",
                "entry.generation=entry.generation.saturating_add(1)",
            ),
            (
                "sys_create",
                "entry.surface.is_none()&&surface_handle_generation_is_usable(entry.generation)",
            ),
        ] {
            let at = find_sub(&chars, 0, &format!("fn {function}"))
                .unwrap_or_else(|| panic!("{function} disappeared from gfx_surface.rs"));
            let open =
                body_opening_brace(&chars, at).unwrap_or_else(|| panic!("{function} has no body"));
            let close = matching_brace(&chars, open)
                .unwrap_or_else(|| panic!("{function} has an unbalanced body"));
            let compact = chars[open + 1..close]
                .iter()
                .filter(|c| !c.is_whitespace())
                .collect::<String>();
            assert!(
                compact.contains(expected),
                "{function} no longer contains `{expected}`"
            );
        }
    }

    /// A `{ … }` const expression inside a parameter's type must not be
    /// mistaken for the helper's body brace: the publication stays inside
    /// the real body and the invariant still holds.
    #[test]
    fn a_braced_parameter_type_does_not_confuse_the_helper_body() {
        let files = vec![synthetic(
            "sched.rs",
            &with_state_enum(
                "fn publish_exited(s: &mut Scheduler, table: [u8; { 4 }], pid: u32) {\n    mm::teardown_pid(pid);\n    if let Some(p) = s.proc_mut(pid) {\n        p.state = State::Exited;\n    }\n}\n",
            ),
        )];
        check_publication_invariant(&files)
            .expect("the body brace is found past the braced parameter");
    }
}
