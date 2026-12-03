//! Host-side **textual** guard for the `Exited` publication invariant
//! (UAL-4b F3-1).
//!
//! `sched::publish_exited` must be the **only** place in
//! `kernel/src/userland/` that assigns `State::Exited`, and it must call
//! `mm::teardown_pid` **before** publishing: the surface registry's lazy
//! dead-owner prune (`gfx_surface::prune_dead`) keys on
//! `sched::process_is_live`, so a tombstone published without the drain
//! would leak the dying process's mmap frames — exactly the trap the UAL-4b
//! review found in `finish_proofs`. A second publication site, a
//! publication outside the helper, or a missing or reordered drain fails
//! `cargo test -p xtask` instead of silently becoming the next review
//! finding.
//!
//! **What this proves — and what it does not.** It proves a *textual*
//! property: the literal token sequence `state = State::Exited` occurs
//! exactly once in the walked tree, inside `publish_exited`, with the
//! drain before it. It is **not** compiler-enforced and it does **not**
//! prove that `Exited` can only be published through the drained helper.
//! Two known holes, both confirmed by the cross-review (MiniMax-M3.1-
//! Flash, PASS-WITH-FIXES), are open:
//!
//! 1. **Indirection.** The detector keys on the *assignment spelling*, so
//!    a publication routed through any indirection — a local binding, a
//!    `const`, `mem::replace`, `ptr::write`, a renamed field, an aliased
//!    variant path — is invisible while this guard stays green. The
//!    mandated fix is to key the detector on the **value** (`State::Exited`)
//!    instead, classifying every mention of the variant.
//! 2. **Scope.** The walk covers `kernel/src/userland/` only. That is
//!    sufficient today only because no code outside the directory can
//!    obtain a `&mut Process` / `&mut State`; the guard asserts neither
//!    `sched_mut`'s privacy nor the absence of such an accessor, so the
//!    reachable set can widen with nothing failing. The mandated fix is to
//!    walk `kernel/src` instead.
//!
//! **The durable fix** is to make the compiler enforce the invariant:
//! move `Process`/`State` into `kernel/src/userland/sched.rs`, or make
//! `Process::state` private to `process.rs` with the write path living in
//! `sched.rs`. Until that lands, do not describe the invariant as
//! "structural" or "compiler-enforced" — it is a textual guard with the
//! two holes above. See `docs/agent-briefs/10-ual4b-f3-remediation.md` §9.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    /// Walked recursively, in sorted order, refusing symlinks.
    const KERNEL_USERLAND_DIR: &str = "kernel/src/userland";
    /// The one function allowed to publish `State::Exited`.
    const HELPER: &str = "publish_exited";
    /// The drain that must precede the publication inside the helper.
    const DRAIN: &str = "teardown_pid(";
    /// The assignment the helper owns.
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
                "refusing to follow symbolic link {} while walking {KERNEL_USERLAND_DIR}; use regular files inside the kernel tree",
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
        if first == '\\' {
            return true;
        }
        (first == '_' || first.is_alphabetic()) && chars.get(at + 2) == Some(&'\'')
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

    // --- publication-site detection ------------------------------------------

    fn prev_non_ws(chars: &[char], from: usize) -> Option<usize> {
        (0..from).rev().find(|&i| !chars[i].is_whitespace())
    }

    /// Char indices where an identifier named `state` is assigned
    /// `State::Exited` — `p.state = State::Exited` and its alias forms
    /// (`*state = …`). Comparisons (`!=`, `==`, `<=`, `>=`, `..=`),
    /// compound assignments, struct-literal fields (`state: State::Exited`)
    /// and match arms never match.
    fn publication_sites(chars: &[char]) -> Vec<usize> {
        let needle: Vec<char> = PUBLICATION.chars().collect();
        let mut sites = Vec::new();
        if chars.len() < needle.len() {
            return sites;
        }
        for start in 0..=chars.len() - needle.len() {
            if chars[start..start + needle.len()] != needle[..] {
                continue;
            }
            // The token immediately before the value must be exactly `=`.
            let Some(eq) = prev_non_ws(chars, start) else {
                continue;
            };
            if chars[eq] != '=' {
                continue;
            }
            if let Some(before) = prev_non_ws(chars, eq)
                && "!><+-*/%&|^:.".contains(chars[before])
            {
                continue;
            }
            // … and the identifier ending right before it must be `state`.
            let Some(end) = prev_non_ws(chars, eq) else {
                continue;
            };
            if !(chars[end].is_alphanumeric() || chars[end] == '_') {
                continue;
            }
            let mut begin = end;
            while begin > 0 && (chars[begin - 1].is_alphanumeric() || chars[begin - 1] == '_') {
                begin -= 1;
            }
            let ident: String = chars[begin..=end].iter().collect();
            if ident == "state" {
                sites.push(start);
            }
        }
        sites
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
    /// 2. exactly one `state = State::Exited` assignment exists in the tree;
    /// 3. that assignment is inside the helper's body;
    /// 4. the helper's body calls `teardown_pid(` before the assignment.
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
                "no `{HELPER}` helper found in {KERNEL_USERLAND_DIR}; the drain-before-publish invariant has no owner"
            ));
        }
        if helpers.len() > 1 {
            let listed = helpers
                .iter()
                .map(|&(file, start, _)| where_is(file, start))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "expected exactly one `{HELPER}` helper in {KERNEL_USERLAND_DIR}, found {}: {listed}",
                helpers.len()
            ));
        }
        let (helper_file, body_start, body_end) = helpers[0];

        let mut sites: Vec<(usize, usize)> = Vec::new();
        for (file, (_, chars)) in sources.iter().enumerate() {
            for at in publication_sites(chars) {
                sites.push((file, at));
            }
        }
        if sites.is_empty() {
            return Err(format!(
                "expected exactly one `state = {PUBLICATION}` publication site in {KERNEL_USERLAND_DIR}, found 0; the helper no longer publishes, so the guard cannot enforce the drain"
            ));
        }
        if sites.len() > 1 {
            let listed = sites
                .iter()
                .map(|&(file, at)| where_is(file, at))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "expected exactly one `state = {PUBLICATION}` publication site in {KERNEL_USERLAND_DIR}, found {}; every termination path must publish through `{HELPER}`: {listed}",
                sites.len()
            ));
        }
        let (site_file, site_at) = sites[0];
        if site_file != helper_file || site_at < body_start || site_at >= body_end {
            return Err(format!(
                "`state = {PUBLICATION}` at {} is not inside the `{HELPER}` helper (body at {}); every termination path must publish through the helper",
                where_is(site_file, site_at),
                where_is(helper_file, body_start),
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
    fn real_userland_tree_publishes_exited_once_through_the_drained_helper() {
        let root = crate::repo_root();
        let directory = root.join(KERNEL_USERLAND_DIR);
        let mut paths = Vec::new();
        collect_rust_files(&directory, &mut paths);
        paths.sort();
        assert!(
            !paths.is_empty(),
            "no .rs files found under {KERNEL_USERLAND_DIR}; the walker or the kernel tree moved"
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
            synthetic("sched.rs", HELPER_OK),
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
            "fn publish_exited(s: &mut Scheduler, pid: u32) {\n    mm::teardown_pid(pid);\n}\n\nfn kill_now(p: &mut Process) {\n    p.state = State::Exited;\n}\n",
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
            "fn publish_exited(s: &mut Scheduler, pid: u32) {\n    if let Some(p) = s.proc_mut(pid) {\n        p.state = State::Exited;\n    }\n    mm::teardown_pid(pid);\n}\n",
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
            "fn publish_exited(s: &mut Scheduler, pid: u32) {\n    if let Some(p) = s.proc_mut(pid) {\n        p.state = State::Exited;\n    }\n}\n",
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
";
        assert!(
            publication_sites(&normalize(comparisons).chars().collect::<Vec<_>>()).is_empty(),
            "a comparison was counted as a publication site"
        );
        let files = vec![
            synthetic("sched.rs", HELPER_OK),
            synthetic("elsewhere.rs", comparisons),
        ];
        check_publication_invariant(&files).expect("comparisons are not publications");
    }

    /// Every operator that can sit between an identifier and
    /// `State::Exited` except a plain `=` — comparisons (`!=`, `==`, `<=`,
    /// `>=`, `..=`), a compound assignment (`+=`) and a struct-literal
    /// field (`state:`) — must never count as a publication site.
    #[test]
    fn comparison_and_compound_operators_never_count_as_publications() {
        let source = "\
fn operators(p: &Process) -> bool {
    let mut matched = p.state != State::Exited;
    matched &= p.state == State::Exited;
    matched &= p.state <= State::Exited;
    matched &= p.state >= State::Exited;
    let mut state = State::Running;
    state += State::Exited;
    let rebuilt = Process { state: State::Exited, pid: 7 };
    let ranged = p.state ..= State::Exited;
    let _ = (state, rebuilt, ranged);
    matched
}
";
        assert!(
            publication_sites(&normalize(source).chars().collect::<Vec<_>>()).is_empty(),
            "a comparison or compound assignment was counted as a publication site"
        );
    }

    /// A `{ … }` const expression inside a parameter's type must not be
    /// mistaken for the helper's body brace: the publication stays inside
    /// the real body and the invariant still holds.
    #[test]
    fn a_braced_parameter_type_does_not_confuse_the_helper_body() {
        let files = vec![synthetic(
            "sched.rs",
            "fn publish_exited(s: &mut Scheduler, table: [u8; { 4 }], pid: u32) {\n    mm::teardown_pid(pid);\n    if let Some(p) = s.proc_mut(pid) {\n        p.state = State::Exited;\n    }\n}\n",
        )];
        check_publication_invariant(&files)
            .expect("the body brace is found past the braced parameter");
    }
}
