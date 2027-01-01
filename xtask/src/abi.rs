#[cfg(test)]
mod tests {
    use crate::repo_root;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    const KERNEL_USERLAND_DIR: &str = "kernel/src/userland";
    const USERLIB: &str = "userlib/src/lib.rs";
    const SYSCALL_DOC: &str = "docs/syscall-abi.md";
    const DOC_TABLE_HEADER: &str = "| # | Name | Args (SysV order) | Success | Failure |";

    // The filesystem calls deliberately have different names on the two sides.
    // Any further kernel/userlib naming difference must be fixed or recorded here
    // deliberately, with both names, rather than silently becoming ABI convention.
    const KNOWN_NAME_DIVERGENCES: &[(u64, &str, &str)] = &[
        (12, "NR_READ", "NR_FS_READ"),
        (13, "NR_WRITE", "NR_FS_WRITE"),
    ];

    // These module-local kernel names are a real import footgun: choosing the
    // wrong module changes the syscall number. Record them; renaming is a
    // separate kernel change, not something this host-only guard may do.
    const KNOWN_KERNEL_NAME_COLLISIONS: &[(&str, &[u64])] =
        &[("NR_READ", &[4, 12]), ("NR_WRITE", &[0, 13])];

    #[derive(Debug)]
    struct Constant {
        name: String,
        number: u64,
        file: PathBuf,
        line: usize,
    }

    #[derive(Debug)]
    struct DocRow {
        number: u64,
        name: String,
        line: usize,
    }

    pub(super) fn read_repo_file(root: &Path, relative: &str) -> String {
        std::fs::read_to_string(root.join(relative))
            .or_else(|_| {
                let uroot = crate::lane_common::userland_root(root)?;
                std::fs::read_to_string(uroot.join(relative)).map_err(|e| e.to_string())
            })
            .unwrap_or_else(|error| panic!("failed to read {relative}: {error}"))
    }

    #[derive(Default)]
    struct CodeNormalizer {
        block_comment_depth: usize,
        in_string: bool,
        raw_string_hashes: Option<usize>,
    }

    /// Two views of the same source line. `code` retains literal contents for
    /// diagnostics and attribute parsing; `without_literals` replaces every
    /// string, raw-string and char-literal body with spaces so token searches
    /// cannot mistake text for Rust code.
    #[derive(Debug)]
    struct CodeProjection {
        code: String,
        without_literals: String,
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
        /// Strip comments while preserving literal boundaries. The same scan
        /// emits both projections, so the searchable view cannot drift from
        /// the normaliser's string, raw-string, char-literal and lifetime
        /// handling.
        fn strip_comments(&mut self, line: &str) -> CodeProjection {
            let bytes = line.as_bytes();
            let mut code = String::with_capacity(line.len());
            let mut without_literals = String::with_capacity(line.len());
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
                        code.push_str(&line[index..end]);
                        push_blanked_literal(&mut without_literals, &line[index..closing_start]);
                        without_literals.push_str(&line[closing_start..end]);
                        index = end;
                        self.raw_string_hashes = None;
                    } else {
                        code.push_str(&line[index..]);
                        push_blanked_literal(&mut without_literals, &line[index..]);
                        index = bytes.len();
                    }
                    continue;
                }
                if self.in_string {
                    if let Some(end) = quoted_end(line, index, b'"') {
                        code.push_str(&line[index..end]);
                        push_blanked_literal(&mut without_literals, &line[index..end - 1]);
                        without_literals.push('"');
                        index = end;
                        self.in_string = false;
                    } else {
                        code.push_str(&line[index..]);
                        push_blanked_literal(&mut without_literals, &line[index..]);
                        index = bytes.len();
                    }
                    continue;
                }
                if line[index..].starts_with("//") {
                    break;
                }
                if line[index..].starts_with("/*") {
                    self.block_comment_depth = 1;
                    code.push(' ');
                    without_literals.push(' ');
                    index += 2;
                    continue;
                }
                if let Some((content_start, hashes)) = raw_string_prefix(line, index) {
                    code.push_str(&line[index..content_start]);
                    without_literals.push_str(&line[index..content_start]);
                    index = content_start;
                    self.raw_string_hashes = Some(hashes);
                    continue;
                }
                if bytes[index] == b'"' {
                    code.push('"');
                    without_literals.push('"');
                    index += 1;
                    self.in_string = true;
                    continue;
                }
                if bytes[index] == b'\''
                    && !lifetime_at(line, index)
                    && let Some(end) = quoted_end(line, index + 1, b'\'')
                {
                    code.push_str(&line[index..end]);
                    without_literals.push('\'');
                    push_blanked_literal(&mut without_literals, &line[index + 1..end - 1]);
                    without_literals.push('\'');
                    index = end;
                    continue;
                }
                let length = next_char_len(line, index);
                code.push_str(&line[index..index + length]);
                without_literals.push_str(&line[index..index + length]);
                index += length;
            }
            CodeProjection {
                code,
                without_literals,
            }
        }

        fn normalize_line(&mut self, line: &str) -> CodeProjection {
            let projection = self.strip_comments(line);
            CodeProjection {
                code: normalize_code(&projection.code),
                without_literals: normalize_code(&projection.without_literals),
            }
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

    fn leading_identifier(code: &str) -> &str {
        let end = code
            .char_indices()
            .find(|(_, character)| !identifier_character(*character))
            .map(|(index, _)| index)
            .unwrap_or(code.len());
        &code[..end]
    }

    fn identifier_character(character: char) -> bool {
        if character.is_ascii() {
            character.is_ascii_alphanumeric() || character == '_'
        } else {
            // Rust identifiers are Unicode. Over-approximate non-ASCII XID
            // characters rather than truncating a homoglyph or combining-mark
            // name into an invisible declaration; the canonical parser below
            // still accepts ASCII uppercase names only.
            !character.is_whitespace()
        }
    }

    /// Return the text after a standalone `const` occurrence. Both ends of the
    /// keyword are bounded so names such as `constant` cannot trigger it.
    fn after_standalone_const(code: &str, start: usize) -> Option<&str> {
        if code[..start]
            .chars()
            .next_back()
            .is_some_and(identifier_character)
        {
            return None;
        }
        let after_const = &code[start + "const".len()..];
        if after_const.chars().next().is_some_and(identifier_character) {
            return None;
        }
        Some(after_const)
    }

    /// Find a standalone `const` token followed by an `NR_`-prefixed
    /// identifier and its type-annotation colon anywhere in a normalized,
    /// literal-blanked line. The colon distinguishes a declaration from uses
    /// such as `&raw const NR_READ`.
    fn contains_syscall_declaration(code: &str) -> bool {
        code.match_indices("const").any(|(start, _)| {
            after_standalone_const(code, start).is_some_and(|after| {
                let after = after.trim_start();
                let name = leading_identifier(after);
                name.starts_with("NR_") && after[name.len()..].trim_start().starts_with(':')
            })
        })
    }

    /// Whether the standalone `const` at `start` is a raw-pointer qualifier
    /// rather than the beginning of a constant declaration.
    fn const_is_type_qualifier(code: &str, start: usize) -> bool {
        let before = code[..start].trim_end();
        if before.ends_with('*') {
            return true;
        }
        before.strip_suffix("raw").is_some_and(|before_raw| {
            !before_raw
                .chars()
                .next_back()
                .is_some_and(identifier_character)
                && before_raw.trim_end().ends_with('&')
        })
    }

    /// Preserve split-declaration lookahead even when a wrapper precedes the
    /// trailing `const`. Without this, `fn f() { pub const` on one line and
    /// `NR_X: u64 = 37;` on the next would combine the position and split holes.
    /// Raw-pointer qualifiers are not incomplete constant declarations.
    fn ends_with_declaration_const(code: &str) -> bool {
        code.match_indices("const").any(|(start, _)| {
            after_standalone_const(code, start).is_some_and(|after| {
                after.trim().is_empty() && !const_is_type_qualifier(code, start)
            })
        })
    }

    /// Detect the other incomplete declaration shape: a standalone declaration
    /// `const` whose `NR_` name reaches the end of the code-only line. The name
    /// must immediately follow that `const`; this keeps inline-const blocks and
    /// other expressions from becoming declaration heads. Raw-pointer qualifiers
    /// are uses, just as they are for the trailing-const lookahead above.
    fn ends_with_syscall_declaration_name(code: &str) -> bool {
        code.match_indices("const").any(|(start, _)| {
            after_standalone_const(code, start).is_some_and(|after| {
                if const_is_type_qualifier(code, start) {
                    return false;
                }
                let name = after.trim_start();
                name.starts_with("NR_") && leading_identifier(name).len() == name.len()
            })
        })
    }

    /// Whether `const NR_NAME` at `index` continues a raw-pointer or pointer
    /// qualifier from the previous code line. Without this cross-line context,
    /// `&raw` / `const NR_READ` / `;` would look like a declaration head even
    /// though the same-line `&raw const NR_READ` form is already ignored.
    fn continues_const_type_qualifier(normalized: &[CodeProjection], index: usize) -> bool {
        let current = normalized[index].without_literals.as_str();
        let Some(name) = current.strip_prefix("const ") else {
            return false;
        };
        if !name.starts_with("NR_") || leading_identifier(name).len() != name.len() {
            return false;
        }
        let Some(previous) = normalized[..index]
            .iter()
            .rev()
            .find(|line| !line.code.is_empty())
        else {
            return false;
        };
        let combined = format!("{} const", previous.without_literals);
        const_is_type_qualifier(&combined, combined.len() - "const".len())
    }

    /// Parse the canonical declaration shape. This is the same strict parser
    /// used by the repository guard: unrestricted `pub`, an uppercase `NR_*`
    /// name, type `u64`, and a decimal value terminated by a semicolon.
    fn parse_canonical_constant(code: &str) -> Option<(&str, u64)> {
        let (name, value) = code
            .strip_prefix("pub const ")
            .and_then(|rest| rest.split_once(':'))?;
        let value = value
            .trim()
            .strip_prefix("u64")
            .and_then(|rest| rest.trim_start().strip_prefix('='))
            .and_then(|rest| rest.trim().strip_suffix(';'))?;
        let number = value.trim().parse::<u64>().ok()?;
        (name.starts_with("NR_")
            && name.len() > 3
            && name
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_'))
        .then_some((name, number))
    }

    /// Whether a name/colon split completes the canonical declaration when its
    /// two code-only projections are joined. The colon must begin the next code
    /// line; joining without a space reconstructs `NR_NAME: u64 = <N>;`.
    fn canonical_name_colon_continuation(head: &str, continuation: &str) -> bool {
        continuation.starts_with(':')
            && parse_canonical_constant(&format!("{head}{continuation}")).is_some()
    }

    #[derive(Debug, PartialEq, Eq)]
    enum LineDecision<'a> {
        Ignore,
        Declaration { name: &'a str, number: u64 },
        IncompleteDeclaration,
        IncompleteDeclarationAfterName,
        RejectUnsupported,
        RejectMalformed,
    }

    /// Pure per-line decision used by both the repository parser and focused
    /// regression tests. `normalised` must be the literal-blanked projection.
    /// An `NR_` declaration anywhere on the line must still occupy the whole
    /// line in canonical form; wrappers, macro bodies and extra tokens reject.
    /// A trailing standalone `const` or declaration name remains incomplete so
    /// `parse_constants` can keep its next-line lookahead and reject split
    /// declarations, even when a function or macro wrapper precedes it on the
    /// same line.
    fn classify_line(normalised: &str) -> LineDecision<'_> {
        if !contains_syscall_declaration(normalised) {
            return if ends_with_declaration_const(normalised) {
                LineDecision::IncompleteDeclaration
            } else if ends_with_syscall_declaration_name(normalised) {
                LineDecision::IncompleteDeclarationAfterName
            } else {
                LineDecision::Ignore
            };
        }
        if !normalised.starts_with("pub const NR_") {
            return LineDecision::RejectUnsupported;
        }
        match parse_canonical_constant(normalised) {
            Some((name, number)) => LineDecision::Declaration { name, number },
            None => LineDecision::RejectMalformed,
        }
    }

    fn parse_constants(root: &Path, path: &Path) -> Vec<Constant> {
        let display_path = path.strip_prefix(root).unwrap_or(path);
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
        let mut normalizer = CodeNormalizer::default();
        let normalized = text
            .lines()
            .map(|line| normalizer.normalize_line(line))
            .collect::<Vec<_>>();
        let mut constants = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line_number = index + 1;
            let original = line.trim();
            let declaration = &normalized[index].code;
            let unsupported = || {
                format!(
                    "unsupported syscall constant declaration at {}:{line_number}: expected exactly `pub const NR_<NAME>: u64 = <N>;`, original `{original}`, normalised `{declaration}`; write the declaration on one line with unrestricted `pub`, type `u64`, and a decimal value",
                    display_path.display()
                )
            };
            let malformed = || {
                format!(
                    "malformed syscall constant at {}:{line_number}: expected `pub const NR_<NAME>: u64 = <N>;`, original `{original}`, normalised `{declaration}`",
                    display_path.display()
                )
            };
            let (name, number) = match classify_line(&normalized[index].without_literals) {
                LineDecision::Ignore => continue,
                LineDecision::IncompleteDeclaration => {
                    let next_name = normalized[index + 1..]
                        .iter()
                        .find(|line| !line.code.is_empty())
                        .map(|line| leading_identifier(&line.code))
                        .unwrap_or("");
                    if next_name.starts_with("NR_") {
                        panic!("{}", unsupported());
                    }
                    continue;
                }
                LineDecision::IncompleteDeclarationAfterName => {
                    let continuation = normalized[index + 1..]
                        .iter()
                        .find(|line| !line.code.is_empty())
                        .map(|line| line.without_literals.as_str())
                        .unwrap_or("");
                    if !continuation.starts_with(':')
                        && continues_const_type_qualifier(&normalized, index)
                    {
                        continue;
                    }
                    // A canonical continuation is still rejected: the guard's
                    // contract is one canonical declaration on one line. The
                    // lookahead distinguishes it from a malformed or absent
                    // continuation, but neither shape may disappear silently.
                    if canonical_name_colon_continuation(
                        &normalized[index].without_literals,
                        continuation,
                    ) {
                        panic!("{}", unsupported());
                    }
                    panic!("{}", malformed());
                }
                LineDecision::RejectUnsupported => panic!("{}", unsupported()),
                LineDecision::RejectMalformed => panic!("{}", malformed()),
                LineDecision::Declaration { name, number } => (name, number),
            };
            constants.push(Constant {
                name: name.to_owned(),
                number,
                file: display_path.to_path_buf(),
                line: line_number,
            });
        }
        constants
    }

    fn collect_kernel_rust_files(directory: &Path, files: &mut Vec<PathBuf>) {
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
                collect_kernel_rust_files(&path, files);
            } else if file_type.is_file()
                && path.extension().is_some_and(|extension| extension == "rs")
            {
                files.push(path);
            }
        }
    }

    fn kernel_constants(root: &Path) -> Vec<Constant> {
        let directory = root.join(KERNEL_USERLAND_DIR);
        let mut files = Vec::new();
        collect_kernel_rust_files(&directory, &mut files);
        files.sort();
        let constants = files
            .iter()
            .flat_map(|path| parse_constants(root, path))
            .collect::<Vec<_>>();
        assert!(
            !constants.is_empty(),
            "no `pub const NR_*` declarations found in {KERNEL_USERLAND_DIR}; the parser or the live ABI source moved"
        );
        constants
    }

    fn doc_table_header(lines: &[&str]) -> usize {
        lines
            .iter()
            .position(|line| line.trim() == DOC_TABLE_HEADER)
            .unwrap_or_else(|| {
                panic!("{SYSCALL_DOC}: could not find the §4 live syscall table header")
            })
    }

    fn doc_table(root: &Path) -> Vec<DocRow> {
        let text = read_repo_file(root, SYSCALL_DOC);
        let lines = text.lines().collect::<Vec<_>>();
        let header = doc_table_header(&lines);
        let mut rows = Vec::new();
        for (index, line) in lines.iter().enumerate().skip(header + 1) {
            let trimmed = line.trim();
            if !trimmed.starts_with('|') {
                if !rows.is_empty() {
                    break;
                }
                continue;
            }
            let cells = trimmed
                .trim_end_matches('|')
                .trim_start_matches('|')
                .split('|')
                .map(str::trim)
                .collect::<Vec<_>>();
            if cells.len() < 2 || cells[0] == "---" {
                continue;
            }
            let line_number = index + 1;
            let Ok(number) = cells[0].parse::<u64>() else {
                panic!(
                    "{SYSCALL_DOC}:{line_number}: malformed syscall number `{}` in the live table",
                    cells[0]
                );
            };
            let name_cell = cells[1];
            let name = name_cell
                .strip_prefix('`')
                .and_then(|rest| rest.split_once('`').map(|(name, _)| name))
                .unwrap_or_else(|| {
                    panic!(
                        "{SYSCALL_DOC}:{line_number}: syscall {number} has no backticked name in `{name_cell}`"
                    )
                });
            assert!(
                !name.is_empty()
                    && name.bytes().all(|byte| byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'_'),
                "{SYSCALL_DOC}:{line_number}: syscall {number} has invalid docs name `{name}`"
            );
            rows.push(DocRow {
                number,
                name: name.to_owned(),
                line: line_number,
            });
        }
        assert!(
            !rows.is_empty(),
            "{SYSCALL_DOC}: the §4 live syscall table contains no rows"
        );
        rows
    }

    /// Read the optional `numbers MIN–MAX` statement in the document title.
    /// Omitting `numbers` is allowed; once that token is present the range must
    /// use the en-dash form and valid decimal bounds, never silently disappear
    /// because its spelling changed.
    fn doc_title_range(title: &str) -> Option<(u64, u64)> {
        let (_, after_numbers) = title.split_once("numbers")?;
        let after_numbers = after_numbers.trim_start();
        if !after_numbers
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_digit())
        {
            panic!(
                "{SYSCALL_DOC}:1: malformed title range `{after_numbers}`; expected `numbers MIN–MAX` with decimal bounds and an en dash"
            );
        }
        let range = after_numbers
            .split(|character: char| character.is_whitespace() || character == ')')
            .next()
            .expect("a numeric title range starts with a non-empty token");
        let (minimum, maximum) = range.split_once('–').unwrap_or_else(|| {
            panic!("{SYSCALL_DOC}:1: malformed title range `{range}`; expected `MIN–MAX`")
        });
        let minimum = minimum.parse::<u64>().unwrap_or_else(|_| {
            panic!("{SYSCALL_DOC}:1: invalid minimum in title range `{range}`")
        });
        let maximum = maximum.parse::<u64>().unwrap_or_else(|_| {
            panic!("{SYSCALL_DOC}:1: invalid maximum in title range `{range}`")
        });
        Some((minimum, maximum))
    }

    fn assert_doc_title_range(title: &str, actual_min: u64, actual_max: u64) {
        let Some((stated_min, stated_max)) = doc_title_range(title) else {
            return;
        };
        assert_eq!(
            stated_min, actual_min,
            "{SYSCALL_DOC}:1: title claims minimum {stated_min}, but the §4 table's smallest number is {actual_min}"
        );
        assert_eq!(
            stated_max, actual_max,
            "{SYSCALL_DOC}:1: title claims maximum {stated_max}, but the §4 table's largest number is {actual_max}"
        );
    }

    fn grouped_by_number(constants: &[Constant]) -> BTreeMap<u64, Vec<&Constant>> {
        let mut grouped = BTreeMap::<u64, Vec<&Constant>>::new();
        for constant in constants {
            grouped.entry(constant.number).or_default().push(constant);
        }
        grouped
    }

    fn assert_unique_numbers<'a>(
        side: &str,
        constants: &'a [Constant],
    ) -> BTreeMap<u64, &'a Constant> {
        let grouped = grouped_by_number(constants);
        let duplicates = grouped
            .iter()
            .filter(|(_, declarations)| declarations.len() > 1)
            .map(|(number, declarations)| {
                let locations = declarations
                    .iter()
                    .map(|constant| {
                        format!(
                            "{}:{} ({})",
                            constant.file.display(),
                            constant.line,
                            constant.name
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("number {number}: {locations}")
            })
            .collect::<Vec<_>>();
        assert!(
            duplicates.is_empty(),
            "{side} assigns one syscall number to multiple constants:\n{}",
            duplicates.join("\n")
        );
        grouped
            .into_iter()
            .map(|(number, mut declarations)| (number, declarations.remove(0)))
            .collect()
    }

    fn numbers(map: &BTreeMap<u64, &Constant>) -> BTreeSet<u64> {
        map.keys().copied().collect()
    }

    fn number_list(numbers: &BTreeSet<u64>) -> String {
        format!(
            "[{}]",
            numbers
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )
    }

    fn record_set_difference(
        problems: &mut Vec<String>,
        present: &BTreeSet<u64>,
        absent: &BTreeSet<u64>,
        present_side: &str,
        absent_side: &str,
    ) {
        let difference = present.difference(absent).copied().collect::<BTreeSet<_>>();
        if !difference.is_empty() {
            problems.push(format!(
                "present in {present_side} but missing from {absent_side}: {}",
                number_list(&difference)
            ));
        }
    }

    fn known_divergence(number: u64) -> Option<(u64, &'static str, &'static str)> {
        KNOWN_NAME_DIVERGENCES
            .iter()
            .copied()
            .find(|(known_number, _, _)| *known_number == number)
    }

    /// Normalise one source file with comment state carried across lines. Each
    /// returned entry is one non-empty source line: kernel-mm needles must match
    /// within a line, never across an artificial join. Literal blanking and
    /// comment handling remain shared with the syscall guard.
    pub(super) fn normalized_source_without_literals(source: &str) -> Vec<String> {
        let mut normalizer = CodeNormalizer::default();
        source
            .lines()
            .map(|line| normalizer.normalize_line(line).without_literals)
            .filter(|line| !line.is_empty())
            .collect()
    }

    fn normalized_search_projection(source: &str) -> String {
        // Compatibility adapter for this module's ten single-line classifier
        // tests. For those inputs this is byte-identical to the old projection;
        // the production mm pins use the line-preserving vector directly.
        normalized_source_without_literals(source).join(" ")
    }

    /// Programs read their argv header at an address of their own copy. With another
    /// one they would take their own stack for it (issue #95).
    #[test]
    fn userlib_has_the_kernels_place_for_the_arguments() {
        let root = repo_root();
        let memory = read_repo_file(&root, "kernel/src/memory.rs");
        assert!(memory.contains("pub const USER_BASE: u64 = 0x0000_0080_0000_0000;"));
        assert!(memory.contains("pub const USER_END: u64 = USER_BASE + (1 << 30);"));
        let spawn = read_repo_file(&root, "kernel/src/userland/spawn.rs");
        assert!(spawn.contains("pub const ARGV_BASE: u64 = USER_END - stack::HEADER_BYTES;"));
        let user_end = 0x80_0000_0000_u64 + (1 << 30);
        assert_eq!(
            user_end - mmpolicy::stack::HEADER_BYTES,
            0x0000_0080_3fff_ffe0
        );
        let userlib = read_repo_file(&root, USERLIB);
        assert!(userlib.contains("pub const ARGV_BASE: usize = 0x0000_0080_3fff_ffe0;"));
    }

    #[test]
    fn normalized_mm_projection_cannot_match_across_source_lines() {
        let source = "table_frames: [u64;\nMAX_TABLE_FRAMES_PER_PROCESS],";
        let lines = normalized_source_without_literals(source);
        assert_eq!(
            lines,
            ["table_frames: [u64;", "MAX_TABLE_FRAMES_PER_PROCESS],"]
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.contains("table_frames: [u64; MAX_TABLE_FRAMES_PER_PROCESS]")),
            "a needle must not match across two physical source lines"
        );
        assert_eq!(
            normalized_search_projection(source),
            "table_frames: [u64; MAX_TABLE_FRAMES_PER_PROCESS],",
            "the classifier compatibility adapter must retain its separator"
        );
    }

    #[test]
    fn one_line_wrappers_cannot_hide_syscall_declarations() {
        for source in [
            "fn new_syscall() { pub const NR_NEW_SYSCALL: u64 = 37; }",
            "macro_rules! emit { () => { pub const NR_NEW_SYSCALL: u64 = 37; } }",
        ] {
            let normalised = normalized_search_projection(source);
            assert_eq!(
                classify_line(&normalised),
                LineDecision::RejectUnsupported,
                "wrapper must fail closed: {source}"
            );
        }
    }

    #[test]
    fn canonical_syscall_declaration_classifies_and_parses() {
        let normalised = normalized_search_projection("pub const NR_NEW_SYSCALL: u64 = 37;");
        assert_eq!(
            classify_line(&normalised),
            LineDecision::Declaration {
                name: "NR_NEW_SYSCALL",
                number: 37,
            }
        );
    }

    #[test]
    fn comments_and_literal_contents_cannot_fake_syscall_declarations() {
        for source in [
            "/// see NR_HOLE_B for details",
            "// see NR_HOLE_B for details",
            r#"const S: &str = "NR_HOLE_E";"#,
            r#"const TEXT: &str = "pub const NR_STRING: u64 = 37;";"#,
            r##"const RAW2: &str = r#"pub const NR_RAW: u64 = 37;"#;"##,
            r#"const QUOTE: char = '\'';"#,
            "fn borrowed<'a>(value: &'a str) {}",
        ] {
            let normalised = normalized_search_projection(source);
            assert_eq!(
                classify_line(&normalised),
                LineDecision::Ignore,
                "non-code text must not trigger declaration parsing: {source}"
            );
        }
    }

    #[test]
    fn non_const_nr_tokens_and_match_arms_are_ignored() {
        for source in [
            "const FOO: u64 = 1;",
            "static NR_X: u64 = 37;",
            "NR_OPEN => sys_open(args[0]),",
            "constant NR_X: u64 = 37;",
        ] {
            let normalised = normalized_search_projection(source);
            assert_eq!(
                classify_line(&normalised),
                LineDecision::Ignore,
                "line has no const NR_* declaration: {source}"
            );
        }
    }

    #[test]
    fn syscall_constant_uses_are_not_declarations() {
        for source in [
            "fn probe() { let _ = &raw const NR_READ; }",
            "fn probe2() { let _ = &raw const NR_READ; }",
            "fn helper() -> u64 { const fn f() -> u64 { NR_READ } f() }",
            "fn d(n: u64) -> u64 { match n { NR_READ => 1, _ => 0 } }",
            "fn p() { let _ = &raw mut NR_READ; }",
            "fn p() { unsafe { core::ptr::read(&raw const NR_READ) } }",
            "fn p() { let x: u64 = NR_READ; }",
            "fn p() { match n { NR_READ => 1, _ => 0 } }",
        ] {
            let normalised = normalized_search_projection(source);
            assert_eq!(
                classify_line(&normalised),
                LineDecision::Ignore,
                "a constant use is not a declaration: {source}"
            );
        }
    }

    #[test]
    fn malformed_and_noncanonical_declarations_still_fail_closed() {
        for source in [
            "fn f() { pub const NR_X: u32 = 37; }",
            "pub const NR_X: u32 = 37;",
            "pub const NR_X: u64 = 37, NR_Y: u64 = 38;",
            "pub const NR_HEX: u64 = 0x25;",
            "pub(crate) const NR_X: u64 = 37;",
        ] {
            let normalised = normalized_search_projection(source);
            assert!(
                matches!(
                    classify_line(&normalised),
                    LineDecision::RejectUnsupported | LineDecision::RejectMalformed
                ),
                "declaration must fail closed: {source}"
            );
        }
    }

    #[test]
    fn non_ascii_syscall_names_are_seen_and_rejected() {
        for name in ["NR_ОPEN", "NR_FOO\u{301}"] {
            let source = format!("pub const {name}: u64 = 37;");
            let normalised = normalized_search_projection(&source);
            assert_eq!(leading_identifier(&source["pub const ".len()..]), name);
            assert_eq!(
                classify_line(&normalised),
                LineDecision::RejectMalformed,
                "a non-ASCII name must reach the ASCII-only canonical parser: {source}"
            );
        }
        for source in ["consté", "const\u{301}"] {
            assert!(
                after_standalone_const(source, 0).is_none(),
                "a Unicode identifier suffix must bound the const keyword: {source}"
            );
        }
    }

    #[test]
    fn split_syscall_declaration_preserves_fail_closed_lookahead() {
        for prefix in [
            "pub const",
            "fn new_syscall() { pub const",
            "macro_rules! emit { () => { pub const",
        ] {
            let mut normalizer = CodeNormalizer::default();
            let first = normalizer.normalize_line(prefix);
            let second = normalizer.normalize_line("NR_SPLIT: u64 = 37;");
            assert_eq!(
                classify_line(&first.without_literals),
                LineDecision::IncompleteDeclaration,
                "trailing const must retain lookahead: {prefix}"
            );
            assert_eq!(leading_identifier(&second.code), "NR_SPLIT");
        }
    }

    #[test]
    fn name_colon_split_preserves_fail_closed_lookahead() {
        for source in [
            "pub const NR_SPLIT",
            "fn new_syscall() { pub const NR_SPLIT",
            "macro_rules! emit { () => { pub const NR_SPLIT",
        ] {
            let normalised = normalized_search_projection(source);
            assert_eq!(
                classify_line(&normalised),
                LineDecision::IncompleteDeclarationAfterName,
                "a declaration name at end of line must retain lookahead: {source}"
            );
        }

        let head = "pub const NR_SPLIT";
        assert!(canonical_name_colon_continuation(head, ": u64 = 37;"));
        for continuation in ["", ";", ": u32 = 37;", ": u64 = 0x25;"] {
            assert!(
                !canonical_name_colon_continuation(head, continuation),
                "an absent or non-canonical continuation must not complete the declaration: `{continuation}`"
            );
        }
    }

    #[test]
    fn line_final_nr_uses_do_not_trigger_name_colon_lookahead() {
        for source in [
            "NR_OPEN",
            "NR_OPEN =>",
            "const NR_OPEN =>",
            "fn p() { let _ = &raw const NR_READ",
            "fn p() { let _ = & raw const NR_READ",
            "fn p() { let _: *const NR_READ",
            "fn p() { let _ = const { NR_READ",
            "'label: { const { NR_READ",
            "const NR_READ;",
        ] {
            let normalised = normalized_search_projection(source);
            assert_eq!(
                classify_line(&normalised),
                LineDecision::Ignore,
                "a use or non-declaration token sequence must stay ignored: {source}"
            );
        }
    }

    #[test]
    fn const_type_qualifiers_do_not_trigger_split_lookahead() {
        for source in [
            "fn p() { let _ = &raw const",
            "fn p() { let _ = & raw const",
            "fn p() { let _: *const",
        ] {
            let normalised = normalized_search_projection(source);
            assert_eq!(
                classify_line(&normalised),
                LineDecision::Ignore,
                "a type qualifier is not an incomplete declaration: {source}"
            );
        }

        for prefix in [
            "fn p() { let _ = &raw",
            "fn p() { let _ = & raw",
            "fn p() { let _: *",
        ] {
            let mut normalizer = CodeNormalizer::default();
            let normalized = [
                normalizer.normalize_line(prefix),
                normalizer.normalize_line("const NR_READ"),
                normalizer.normalize_line(";"),
            ];
            assert!(
                continues_const_type_qualifier(&normalized, 1),
                "the qualifier must still be recognised across lines: {prefix}"
            );
        }
    }

    #[test]
    fn doc_title_range_is_optional_and_parses_en_dash_bounds() {
        let title = "# Userland syscall ABI (live, numbers 0–36)";
        assert_eq!(doc_title_range(title), Some((0, 36)));
        assert_doc_title_range(title, 0, 36);
        assert_eq!(doc_title_range("# Userland syscall ABI"), None);
    }

    #[test]
    #[should_panic(expected = "expected `numbers MIN–MAX` with decimal bounds and an en dash")]
    fn unparseable_doc_title_range_fails_closed() {
        doc_title_range("# Userland syscall ABI (live, numbers: 0–36)");
    }

    #[test]
    #[should_panic(expected = "title claims maximum 99, but the §4 table's largest number is 36")]
    fn stale_doc_title_range_fails_closed() {
        assert_doc_title_range("# Userland syscall ABI (live, numbers 0–99)", 0, 36);
    }

    /// The live syscall numbers and names are one contract across kernel
    /// dispatch, the userlib mirror, and docs/syscall-abi.md §4. A new number or
    /// name must be mirrored in the same change; only the two explicitly listed
    /// filesystem naming divergences are tolerated.
    #[test]
    fn live_syscall_numbers_agree_across_kernel_userlib_and_docs() {
        let root = repo_root();
        let kernel = kernel_constants(&root);
        let userlib_path = {
            let p = root.join(USERLIB);
            if p.is_file() {
                p
            } else {
                crate::lane_common::userland_root(&root)
                    .unwrap()
                    .join(USERLIB)
            }
        };
        let userlib = parse_constants(&root, &userlib_path);
        assert!(
            !userlib.is_empty(),
            "{USERLIB}: no syscall constants found; the user-side ABI mirror is missing or moved"
        );
        let docs = doc_table(&root);

        let kernel_by_number = assert_unique_numbers("kernel", &kernel);
        let userlib_by_number = assert_unique_numbers("userlib", &userlib);

        let mut doc_lines = BTreeMap::<u64, usize>::new();
        for row in &docs {
            if let Some(first_line) = doc_lines.insert(row.number, row.line) {
                panic!(
                    "{SYSCALL_DOC}: duplicate live-table rows for syscall {} at lines {first_line} and {}",
                    row.number, row.line
                );
            }
        }
        for adjacent in docs.windows(2) {
            assert!(
                adjacent[0].number < adjacent[1].number,
                "{SYSCALL_DOC}: live-table numbers must be strictly increasing; line {} has {}, followed by {} on line {}",
                adjacent[0].line,
                adjacent[0].number,
                adjacent[1].number,
                adjacent[1].line
            );
        }
        for row in &docs {
            assert!(
                kernel_by_number.contains_key(&row.number),
                "{SYSCALL_DOC}:{} documents syscall {}, but no kernel NR_* constant declares it",
                row.line,
                row.number
            );
        }

        let kernel_numbers = numbers(&kernel_by_number);
        let userlib_numbers = numbers(&userlib_by_number);
        let doc_numbers = docs.iter().map(|row| row.number).collect::<BTreeSet<_>>();
        let mut problems = Vec::new();
        record_set_difference(
            &mut problems,
            &kernel_numbers,
            &userlib_numbers,
            "kernel",
            "userlib",
        );
        record_set_difference(
            &mut problems,
            &userlib_numbers,
            &kernel_numbers,
            "userlib",
            "kernel",
        );
        record_set_difference(
            &mut problems,
            &kernel_numbers,
            &doc_numbers,
            "kernel",
            SYSCALL_DOC,
        );
        record_set_difference(
            &mut problems,
            &doc_numbers,
            &kernel_numbers,
            SYSCALL_DOC,
            "kernel",
        );
        assert!(
            problems.is_empty(),
            "live syscall number sets drifted apart:\n{}\nAdd/remove the number in kernel, userlib, and the docs table in the same change.",
            problems.join("\n")
        );

        for (number, kernel_constant) in &kernel_by_number {
            let userlib_constant = userlib_by_number[number];
            if let Some((_, expected_kernel, expected_userlib)) = known_divergence(*number) {
                assert!(
                    kernel_constant.name == expected_kernel
                        && userlib_constant.name == expected_userlib,
                    "known name divergence for syscall {number} changed: kernel {}:{} has {}, userlib has {}; expected kernel {expected_kernel} and userlib {expected_userlib}. Update KNOWN_NAME_DIVERGENCES deliberately if this rename is intended.",
                    kernel_constant.file.display(),
                    kernel_constant.line,
                    kernel_constant.name,
                    userlib_constant.name
                );
            } else {
                assert!(
                    kernel_constant.name == userlib_constant.name,
                    "new kernel/userlib name divergence for syscall {number}: kernel {}:{} declares {}, but {USERLIB} declares {}. Fix the names on both sides or add the divergence deliberately to KNOWN_NAME_DIVERGENCES in xtask/src/abi.rs.",
                    kernel_constant.file.display(),
                    kernel_constant.line,
                    kernel_constant.name,
                    userlib_constant.name
                );
            }
        }

        for row in &docs {
            let userlib_constant = userlib_by_number[&row.number];
            let expected = userlib_constant
                .name
                .strip_prefix("NR_")
                .expect("parsed userlib names start with NR_")
                .to_lowercase();
            assert_eq!(
                row.name, expected,
                "{SYSCALL_DOC}:{} names syscall {} `{}`, but {USERLIB} calls it {} (expected docs name `{}`; parenthetical qualifiers are ignored)",
                row.line, row.number, row.name, userlib_constant.name, expected
            );
        }
    }

    /// The IPC handle is part of the ABI's cross-representation contract:
    /// `userlib::ipc_handle` must encode exactly what kernel `ipc::handle`
    /// encodes: the whole PID. Dropping the generation let a stale handle
    /// alias a recycled slot's inbox (same class as the PID/surface/window
    /// generation bugs). The kernel refuses a handle whose generation does not
    /// match the live inbox owner / live PID.
    #[test]
    fn userlib_ipc_handle_is_the_kernels() {
        let tag = u32::try_from(userlib::IPC_TAG).expect("the tag is in the low half");
        assert_eq!(userlib::PID_SLOT_BITS, proctable::LOW_BITS);
        let mixed = (0..100_000u32).map(|n| n.wrapping_mul(0x9E37_79B1));
        for pid in mixed.chain([0x42, 0x0001_0243, 0x0002_0143, u32::MAX]) {
            let handle = userlib::ipc_handle(pid);
            assert_eq!(handle, proctable::handle(tag, pid));
            assert_eq!(proctable::pid_of_handle(tag, handle), Some(pid));
        }
        // The same slot with another generation, in any split of the PID.
        for places in [1, 1 << 12, 1 << 18] {
            let pids = proctable::Pids::for_places(places);
            let [stale, fresh] = [1, 2].map(|n| userlib::ipc_handle(pids.encode(2, n)));
            assert_ne!(stale, fresh);
        }
    }

    /// The kernel uses the functions that the test above compares, and has no
    /// layout or number of processes of its own (issue #93).
    #[test]
    fn the_kernel_takes_pids_and_handles_from_proctable() {
        use crate::f15_pins::tests::{block_after, code, index_of};

        let process = code("kernel/src/userland/process.rs");
        for item in [
            "pub const PIDS: Pids = Pids::for_places(memory::TRACKED_BYTES / LEAST_BYTES + 1);",
            "PIDS.encode(slot, generation)",
            "PIDS.decode(pid)",
        ] {
            index_of(&process, item, "process.rs");
        }
        let ipc = code("kernel/src/userland/ipc.rs");
        index_of(&ipc, "const IPC_TAG: u32 = 0x5000_0000;", "ipc.rs");
        assert_eq!(userlib::IPC_TAG, 0x5000_0000);
        let handle = block_after(&ipc, "pub fn handle(pid: u32)", "ipc.rs");
        index_of(handle, "proctable::handle(IPC_TAG, pid)", "ipc::handle");
        let decode = block_after(&ipc, "fn decode(", "ipc.rs");
        let whole = "proctable::pid_of_handle(IPC_TAG, handle)?;";
        index_of(decode, whole, "ipc::decode");
        index_of(decode, "(slot != 0).then_some(", "ipc::decode");
        let send = block_after(&ipc, "fn sys_send(", "ipc.rs");
        assert!(
            index_of(send, "= decode(target) else", "sys_send")
                < index_of(send, "encode_pid(", "sys_send")
        );
        for file in [
            "process",
            "sched",
            "slots",
            "spawn",
            "ipc",
            "fs",
            "gfx_surface",
            "gfx_window",
            "../gfx/compositor",
            "mm",
            "net",
            "socket",
            "../netstack",
        ] {
            let source = code(&format!("kernel/src/userland/{file}.rs"));
            for cap in [
                "MAX_PROCS",
                "MAX_SURFACES",
                "MAX_LIVE_SURFACES",
                "MAX_SURFACE_",
                "MAX_WIDTH",
                "MAX_HEIGHT",
                "MAX_WINDOWS",
                "TooManyWindows",
                "MAX_FDS",
                "MAX_FREE_FRAMES",
                "SOCK_HANDLES",
                "POOL_PLAIN",
                "POOL_LEN",
                "tls_busy",
            ] {
                assert!(!source.contains(cap), "{file}.rs: {cap} is back");
            }
        }
        // What grows, grows only as far as programs may.
        let slots = code("kernel/src/userland/slots.rs");
        for (source, name) in [
            (&slots, "slots.rs"),
            (&code("kernel/src/userland/sched.rs"), "sched.rs"),
            (
                &code("kernel/src/userland/gfx_surface.rs"),
                "gfx_surface.rs",
            ),
            (&code("kernel/src/gfx/compositor.rs"), "compositor.rs"),
            (&code("kernel/src/userland/fs.rs"), "fs.rs"),
            (&code("kernel/src/userland/net.rs"), "net.rs"),
            (&code("kernel/src/userland/socket.rs"), "socket.rs"),
        ] {
            index_of(source, "heap::admits_for_program)", name);
        }
        let block = "memory::alloc_contiguous_for_program(BLOCK_FRAMES)?";
        index_of(&slots, block, "slots.rs");
    }

    /// The prose summary is a second, human-facing statement of the table's
    /// size and lower/upper bounds. Its wording may change, but deleting it or
    /// leaving stale count/range values after adding a syscall is ABI drift.
    /// The title's optional range is checked against the same table bounds.
    #[test]
    fn syscall_abi_doc_summary_line_matches_the_table() {
        let root = repo_root();
        let text = read_repo_file(&root, SYSCALL_DOC);
        let lines = text.lines().collect::<Vec<_>>();
        let header = doc_table_header(&lines);
        let before_table = lines[..header].join("\n");
        // Deliberately take the first match. A decoy or duplicate summary is
        // ambiguous input and its values must be checked, causing a loud panic
        // on disagreement. Seeking a later "real" summary could hide drift and
        // turn this fail-closed behaviour into a silent pass.
        let summary_start = before_table.find("live surface is the").unwrap_or_else(|| {
            panic!(
                "{SYSCALL_DOC}: could not find the §4 live-surface summary containing `live surface is the` before the table header `{DOC_TABLE_HEADER}`; restore it with the table's current count and range"
            )
        });
        let summary = before_table[summary_start..]
            .split("\n\n")
            .next()
            .expect("a non-empty summary paragraph");
        let before_numbers = summary.split("numbers").next().unwrap_or_else(|| {
            panic!("{SYSCALL_DOC}: live-surface summary does not say `numbers`: {summary}")
        });
        let stated_count = before_numbers
            .split_whitespace()
            .rev()
            .find_map(|word| {
                let digits = word
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>();
                if digits.is_empty() {
                    None
                } else {
                    Some(digits.parse::<u64>().unwrap_or_else(|_| {
                        panic!("{SYSCALL_DOC}: invalid live-surface count `{digits}`")
                    }))
                }
            })
            .unwrap_or_else(|| {
                panic!("{SYSCALL_DOC}: no syscall count found in live-surface summary: {summary}")
            });
        let range = summary
            .split('`')
            .find(|part| part.contains("..="))
            .unwrap_or_else(|| {
                panic!("{SYSCALL_DOC}: no backticked `MIN..=MAX` range in live-surface summary: {summary}")
            });
        let (stated_min, stated_max) = range
            .split_once("..=")
            .unwrap_or_else(|| panic!("{SYSCALL_DOC}: malformed live-surface range `{range}`"));
        let stated_min = stated_min.parse::<u64>().unwrap_or_else(|_| {
            panic!("{SYSCALL_DOC}: invalid minimum in live-surface range `{range}`")
        });
        let stated_max = stated_max.parse::<u64>().unwrap_or_else(|_| {
            panic!("{SYSCALL_DOC}: invalid maximum in live-surface range `{range}`")
        });

        let docs = doc_table(&root);
        let actual_min = docs
            .iter()
            .map(|row| row.number)
            .min()
            .expect("doc_table rejects an empty table");
        let actual_max = docs
            .iter()
            .map(|row| row.number)
            .max()
            .expect("doc_table rejects an empty table");
        assert_eq!(
            stated_count,
            docs.len() as u64,
            "{SYSCALL_DOC}: live-surface prose claims {stated_count} numbers, but the §4 table has {} rows",
            docs.len()
        );
        assert_eq!(
            stated_min, actual_min,
            "{SYSCALL_DOC}: live-surface prose claims minimum {stated_min}, but the §4 table's smallest number is {actual_min}"
        );
        assert_eq!(
            stated_max, actual_max,
            "{SYSCALL_DOC}: live-surface prose claims maximum {stated_max}, but the §4 table's largest number is {actual_max}"
        );
        assert_doc_title_range(lines[0], actual_min, actual_max);
    }

    /// Kernel module-local NR_* names may collide only where this guard records
    /// the existing console/filesystem footguns. Detect both newly introduced
    /// collisions and accidental removal of a known one, and reject duplicate
    /// names within any single source file.
    #[test]
    fn kernel_syscall_constant_name_collisions_are_known() {
        let root = repo_root();
        let kernel = kernel_constants(&root);

        let mut per_file = BTreeMap::<(&Path, &str), (u64, usize)>::new();
        for constant in &kernel {
            let key = (constant.file.as_path(), constant.name.as_str());
            if let Some((first_number, first_line)) =
                per_file.insert(key, (constant.number, constant.line))
            {
                panic!(
                    "kernel file {} declares {} more than once: number {first_number} at line {first_line}, number {} at line {}",
                    constant.file.display(),
                    constant.name,
                    constant.number,
                    constant.line
                );
            }
        }

        let mut names = BTreeMap::<&str, BTreeSet<u64>>::new();
        for constant in &kernel {
            names
                .entry(constant.name.as_str())
                .or_default()
                .insert(constant.number);
        }
        let detected = names
            .into_iter()
            .filter(|(_, numbers)| numbers.len() > 1)
            .map(|(name, numbers)| (name, numbers.into_iter().collect::<Vec<_>>()))
            .collect::<BTreeMap<_, _>>();
        let expected = KNOWN_KERNEL_NAME_COLLISIONS
            .iter()
            .map(|(name, numbers)| (*name, numbers.to_vec()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            detected, expected,
            "kernel NR_* cross-module name collisions changed. Left is detected, right is KNOWN_KERNEL_NAME_COLLISIONS. Fix a new collision or record it deliberately; do not import an NR_* name without checking its module and number."
        );
    }

    /// ABI 74–76 must be wired end to end: the kernel declares the three
    /// numbers in `userland/syscall.rs`, `dispatch_inner` routes them to the
    /// `userland/clip.rs` dispatcher, and that module is registered on the
    /// userland surface. A number declared but never dispatched would answer
    /// `ENOSYS` forever while the docs and `userlib` claimed the call existed.
    #[test]
    fn clipboard_syscalls_are_dispatched_from_the_chain() {
        use crate::f15_pins::tests::{block_after, code};

        let kernel = code("kernel/src/userland/clip.rs");
        let dispatch = block_after(&kernel, "pub fn dispatch_clip(", "clip.rs");
        for arm in [
            "NR_CLIP_SET => sys_clip_set(args[0], args[1]),",
            "NR_CLIP_GET => sys_clip_get(args[0], args[1]),",
            "NR_CLIP_CLEAR => sys_clip_clear(),",
        ] {
            assert!(
                dispatch.contains(arm),
                "clip.rs: dispatch_clip is missing the arm `{arm}`"
            );
        }
        let chain = code("kernel/src/userland/syscall.rs");
        let arm = block_after(
            &chain,
            "n @ (NR_CLIP_SET | NR_CLIP_GET | NR_CLIP_CLEAR) =>",
            "dispatch_inner",
        );
        assert!(
            arm.contains("super::clip::dispatch_clip(n, args)"),
            "syscall.rs: the clipboard arm must dispatch through clip::dispatch_clip"
        );
        let modules = code("kernel/src/userland/mod.rs");
        assert!(
            modules.contains("pub mod clip;"),
            "userland/mod.rs: the clip module is not registered"
        );
    }

    /// `clip_get` is fail-closed in a specific order: validate the destination,
    /// stage the selection, refuse a too-small destination, and only then copy.
    /// A reorder that copies first would partially fill a caller buffer on
    /// `EINVAL`, which the ring-3 proof explicitly forbids.
    #[test]
    fn clip_get_refuses_a_small_buffer_before_any_user_store() {
        use crate::f15_pins::tests::{block_after, code, index_of};

        let kernel = code("kernel/src/userland/clip.rs");
        let get = block_after(&kernel, "fn sys_clip_get(", "clip.rs");
        let validate = index_of(get, "userptr::validate_write(buf, cap)", "sys_clip_get");
        let stage = index_of(get, "clipboard::get(stage())", "sys_clip_get");
        let size_check = index_of(get, "if copy_len != staged {", "sys_clip_get");
        let store = index_of(get, ".write(*byte)", "sys_clip_get");
        assert!(
            validate < stage && stage < size_check && size_check < store,
            "sys_clip_get must validate, stage, size-check and only then store"
        );
        assert!(
            get[size_check..store].contains("return EINVAL"),
            "a destination smaller than the selection must return EINVAL before any store"
        );
        assert!(
            !get.contains("copy_from_slice"),
            "sys_clip_get must not copy into user memory before the size check"
        );
    }

    /// The cap boundary is the review's surviving mutation: `staged > cap`
    /// replaced by `staged > cap + 1` passes the ordering pin above and writes
    /// one byte past the validated window at `cap == staged - 1`.
    ///
    /// Pin the **exact-boundary** form instead: the copy length is the
    /// `min` of the selection and the validated destination (so it can never
    /// exceed `cap`), and every selection that does not fit is refused. The
    /// loose comparison and any `cap + 1` widening are banned outright.
    #[test]
    fn clip_get_copy_bound_is_the_exact_minimum_of_selection_and_cap() {
        use crate::f15_pins::tests::{block_after, code, index_of};

        let kernel = code("kernel/src/userland/clip.rs");
        let get = block_after(&kernel, "fn sys_clip_get(", "clip.rs");
        // Checked first: a `cap + 1` widening must fail with *this* reason,
        // not with a later "missing needle" from the exact-form assertions.
        assert!(
            !get.contains("cap + 1") && !get.contains("cap+1"),
            "the cap may never be widened by one: that is the reviewed overflow"
        );
        assert!(
            !get.contains("staged > cap"),
            "the loose `staged > cap` comparison must stay replaced by the exact-minimum form"
        );
        let bound = index_of(get, "let copy_len = staged.min(cap);", "sys_clip_get");
        let refuse = index_of(get, "if copy_len != staged {", "sys_clip_get");
        let slice = index_of(get, "&stage()[..copy_len]", "sys_clip_get");
        let store = index_of(get, ".write(*byte)", "sys_clip_get");
        assert!(
            bound < refuse && refuse < slice && slice < store,
            "sys_clip_get must bound, refuse, then copy — in that order"
        );
        assert!(
            get[refuse..slice].contains("return EINVAL"),
            "a selection that does not fit must be refused before the copy"
        );
    }

    /// The VMA list of a process must describe that process. It was rebuilt
    /// from the boot image (once even from a hardcoded module), so any other
    /// program got wrong VMAs or none, and its user pointers were refused.
    #[test]
    fn mm_reads_the_segments_from_the_process_page_table() {
        use crate::f15_pins::tests::{block_after, code};

        let mm = code("kernel/src/userland/mm.rs");
        let body = block_after(&mm, "fn initialize(", "mm.rs");
        assert!(body.contains("walk_current_leaf(root, page, false).is_some()"));
        assert!(
            !mm.contains("module::") && !mm.contains("elf::parse"),
            "no image can stand in for the process's own page table"
        );
    }

    /// ABI 77 (`sys_sshd_keys`) is **one-shot**: the staged `host_seed ‖ key`
    /// block crosses to ring 3 exactly once and the kernel copy is zeroed by
    /// the transfer. Round 3 found the mutation `swap` → `load` survived every
    /// gate: a load-based latch never sets, so a second call copies the already
    /// zeroed block and returns `64` instead of `EPERM`, and two racing callers
    /// (if the gate ever stops running at IF=0) would both copy. Each pin below
    /// is the assertion that mutation breaks:
    ///
    /// - `KEYS_TAKEN.swap(true, …)` in the guard → a `load` cannot satisfy it
    ///   (and the `KEYS_TAKEN.load(` negative control rejects read-then-store);
    /// - the guard's arm returns `EPERM` → deleting the refusal fails it;
    /// - the copy happens before the zeroing → deleting the wipe fails it;
    /// - the one-shot is consumed *after* validation and the readiness check →
    ///   moving the swap first lets a bad call burn the boot's only key block.
    #[test]
    fn sshd_keys_is_a_one_shot_that_zeroes_the_kernel_copy() {
        use crate::f15_pins::tests::{block_after, code, index_of};

        let ring3 = code("kernel/src/sshd/ring3.rs");
        let body = block_after(&ring3, "pub(crate) fn sys_sshd_keys(", "ring3.rs");

        assert!(
            body.contains("KEYS_TAKEN.swap(true, Ordering::AcqRel)"),
            "the latch must be consumed with an atomic swap: a load never sets it, so the transfer is not one-shot"
        );
        assert!(
            !body.contains("KEYS_TAKEN.load("),
            "the latch must never be read-then-stored: two callers could both pass the guard"
        );

        let guard = block_after(
            body,
            "if KEYS_TAKEN.swap(true, Ordering::AcqRel)",
            "ring3.rs: the one-shot guard",
        );
        assert!(
            guard.contains("return EPERM;"),
            "the second call must answer EPERM when the swap reports the latch was already taken"
        );

        let copy = index_of(body, "core::ptr::copy_nonoverlapping(", "ring3.rs");
        let wipe = index_of(
            body,
            "core::ptr::write_bytes(src, 0, KEY_BLOCK_LEN)",
            "ring3.rs",
        );
        assert!(
            copy < wipe,
            "the kernel copy must be zeroed after the destination is initialized, not before"
        );

        let ready = index_of(body, "KEYS_READY.load(", "ring3.rs");
        let validate = index_of(body, "userptr::validate_write(", "ring3.rs");
        let swap = index_of(body, "KEYS_TAKEN.swap(true, Ordering::AcqRel)", "ring3.rs");
        assert!(
            ready < swap && validate < swap,
            "a boot with no keys, or a bad length/destination, must not consume the one-shot"
        );

        assert!(
            ring3.contains("NR_SSHD_KEYS => Some(sys_sshd_keys(args[0], args[1]))"),
            "ABI 77 must stay wired to the one-shot handler"
        );
    }

    /// `clip_set` rejects an oversized payload **before** reading the user
    /// buffer, and the substrate's two errors both map to `EINVAL` — the table
    /// in §4 promises exactly that pair and no other errno.
    #[test]
    fn clip_set_refuses_oversize_before_reading_and_mirrors_clip_error() {
        use crate::f15_pins::tests::{block_after, code, index_of};

        let kernel = code("kernel/src/userland/clip.rs");
        let set = block_after(&kernel, "fn sys_clip_set(", "clip.rs");
        let cap = index_of(set, "<= CLIPBOARD_CAP", "sys_clip_set");
        let read = index_of(set, "userptr::validated_slice(buf, len)", "sys_clip_set");
        let call = index_of(set, "clipboard::set(bytes)", "sys_clip_set");
        assert!(
            cap < read && read < call,
            "sys_clip_set must bound the length, validate, then replace"
        );
        let errno = block_after(&kernel, "fn errno(error: ClipError)", "clip.rs");
        assert!(
            errno.contains("ClipError::TooLarge | ClipError::BufferTooSmall => EINVAL"),
            "both ClipError variants must map to EINVAL (docs §4)"
        );
    }

    /// What the programs select, copy and paste with (issue #61): the codes that
    /// the kernel gives the keys, and the longest text it takes.
    #[test]
    fn userlib_mirrors_the_editing_keys_and_the_clipboard_limit() {
        use mmpolicy::keys::{Motion, control, select};

        for (motion, code) in [
            (Motion::Up, userlib::KEY_SELECT_UP),
            (Motion::Down, userlib::KEY_SELECT_DOWN),
            (Motion::Left, userlib::KEY_SELECT_LEFT),
            (Motion::Right, userlib::KEY_SELECT_RIGHT),
            (Motion::Home, userlib::KEY_SELECT_HOME),
            (Motion::End, userlib::KEY_SELECT_END),
            (Motion::PageUp, userlib::KEY_SELECT_PGUP),
            (Motion::PageDown, userlib::KEY_SELECT_PGDN),
        ] {
            assert_eq!(select(motion), code, "{motion:?}");
        }
        for (letter, code) in [
            ('a', userlib::KEY_CTRL_A),
            ('c', userlib::KEY_CTRL_C),
            ('v', userlib::KEY_CTRL_V),
            ('x', userlib::KEY_CTRL_X),
        ] {
            assert_eq!(control(letter).map(i64::from), Some(code), "{letter}");
        }
        let kernel = std::fs::read_to_string(repo_root().join("kernel/src/clipboard.rs"))
            .expect("kernel/src/clipboard.rs");
        let limit = format!("const CLIPBOARD_CAP: usize = {};", userlib::CLIP_CAP);
        assert!(kernel.contains(&limit), "the kernel's limit is not {limit}");
    }

    /// The numbers in the map of `spawn_stdio` (94): what the kernel takes from
    /// `fdtable` is what `userlib` writes.
    #[test]
    fn userlib_mirrors_the_map_of_spawn_stdio() {
        let root = repo_root();
        let kernel = read_repo_file(&root, "fdtable/src/stdio.rs");
        assert_eq!(userlib::PIPE_FD_TAG, 0x8000_0000);
        assert_eq!(userlib::FILE_FD_TAG, 0x4000_0000);
        assert_eq!(userlib::STDIO_MAP_LEN, 24);
        for line in [
            "pub const STDIO_COUNT: usize = 3;",
            "pub const PIPE_FD_TAG: u64 = 0x8000_0000;",
            "pub const FILE_FD_TAG: u64 = 0x4000_0000;",
            "pub const FILE_FD_BITS: u32 = 28;",
            "pub const REQUEST_INHERIT: u64 = 0;",
            "pub const REQUEST_NULL: u64 = 1;",
        ] {
            assert!(kernel.contains(line), "fdtable: `{line}` changed");
        }
        let userlib = crate::lane_common::userland_root(&root)
            .expect("the userland checkout")
            .join(USERLIB);
        let userlib = std::fs::read_to_string(userlib).expect("userlib");
        for line in [
            "Stdio::Inherit => 0,",
            "Stdio::Null => 1,",
            "Stdio::File(fd) if fd >> 28 == FILE_FD_TAG >> 28 => fd,",
        ] {
            assert!(userlib.contains(line), "userlib: `{line}` changed");
        }
        let doc = read_repo_file(&root, "docs/syscall-abi.md");
        assert!(doc.contains("a file descriptor of the caller (`0x4000_0000 | index`)"));
    }

    /// `userlib` must expose the three wrappers with the right syscall number
    /// and argument shape, and the ring-3 `hello` module must actually call the
    /// proof — a wrapper nobody uses proves nothing at runtime.
    #[test]
    fn userlib_and_the_ring3_proof_mirror_the_clipboard_abi() {
        use crate::f15_pins::tests::code;

        let lib = code("userlib/src/lib.rs");
        for needle in [
            "pub fn clip_set(bytes: &[u8]) -> i64",
            "arch::syscall2(NR_CLIP_SET, bytes.as_ptr() as u64, bytes.len() as u64)",
            "pub fn clip_get(buf: &mut [u8]) -> i64",
            "arch::syscall2(NR_CLIP_GET, buf.as_mut_ptr() as u64, buf.len() as u64)",
            "pub fn clip_clear() -> i64",
            "arch::syscall0(NR_CLIP_CLEAR)",
        ] {
            assert!(lib.contains(needle), "userlib is missing `{needle}`");
        }
        let main = code("user/net/src/main.rs");
        assert!(
            main.contains("mod clipboard;") && main.contains("clipboard::prove();"),
            "user/net/src/main.rs must own and call the clipboard proof"
        );
        let proof = code("user/net/src/clipboard.rs");
        assert!(
            proof.contains("clip_get(&mut small) == sys::EINVAL")
                && proof.contains("clip_set(&oversize) == sys::EINVAL"),
            "the ring-3 proof must exercise both fail-closed paths"
        );
        // The cap boundary: the exact-size destination must be accepted and
        // the one-byte-short destination refused with the buffer untouched.
        // Without these two cases the reviewed `cap + 1` mutation is invisible
        // to the ring-3 proof (it only used 8 and 0 against a 26-byte payload).
        assert!(
            proof.contains("let mut exact = [SENTINEL; PAYLOAD.len()];")
                && proof.contains("sys::clip_get(&mut exact)"),
            "the ring-3 proof must accept a destination of exactly the selection length"
        );
        assert!(
            proof.contains("let mut one_short = [SENTINEL; PAYLOAD.len() - 1];")
                && proof.contains("sys::clip_get(&mut one_short) == sys::EINVAL")
                && proof.contains("one_short == [SENTINEL; PAYLOAD.len() - 1]"),
            "the ring-3 proof must refuse a one-byte-short destination untouched"
        );
        let uroot = crate::lane_common::userland_root(&repo_root())
            .expect("the sibling userland checkout must be present");
        let raw = std::fs::read_to_string(uroot.join("user/net/src/clipboard.rs"))
            .expect("cannot read the ring-3 clipboard proof");
        assert!(
            raw.contains("CLIPBOARD_OK"),
            "the proof must emit the CLIPBOARD_OK marker the smoke-user chain asserts"
        );
    }
}

/// D1b F3-4: host-side pins for the kernel half of the policy contract. Keep
/// this test module last: xtask clippy rejects non-test items after test mods.
#[cfg(test)]
mod mm_source {
    use super::tests::{normalized_source_without_literals, read_repo_file};
    use crate::repo_root;

    const KERNEL_MM: &str = "kernel/src/userland/mm.rs";

    fn occurrences(source: &[String], marker: &str) -> Vec<(usize, usize)> {
        source
            .iter()
            .enumerate()
            .flat_map(|(line_index, line)| {
                line.match_indices(marker)
                    .map(move |(column, _)| (line_index, column))
            })
            .collect()
    }

    fn only_tail<'a>(source: &'a [String], marker: &str) -> (usize, &'a str) {
        let found = occurrences(source, marker);
        assert_eq!(
            found.len(),
            1,
            "{KERNEL_MM}: required source marker must occur exactly once within one line: `{marker}`"
        );
        let (line_index, start) = found[0];
        (line_index, &source[line_index][start..])
    }

    fn closing_brace(source: &[String], start: usize) -> usize {
        source
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, line)| line.trim() == "}")
            .map(|(index, _)| index)
            .unwrap_or_else(|| {
                panic!("{KERNEL_MM}: unterminated source block at projected line {start}")
            })
    }

    #[test]
    fn kernel_mm_table_inventory_and_prepare_error_contract_is_pinned() {
        let root = repo_root();
        let raw = read_repo_file(&root, KERNEL_MM);
        let source = normalized_source_without_literals(&raw);
        assert!(
            !source.is_empty(),
            "{KERNEL_MM}: parser produced an empty source projection"
        );

        // M17: a literal bypasses the policy-derived inventory. The count is
        // compared with the policy's own bound, in one place.
        only_tail(
            &source,
            ".filter(|count| *count < MAX_TABLE_FRAMES_PER_PROCESS)",
        );

        // M21: TableLimit and NoFrames are distinct failure causes. Renaming
        // either one onto the other must not survive as equivalent behaviour.
        let enum_marker = "enum PrepareError {";
        let (enum_line, _) = only_tail(&source, enum_marker);
        let enum_end = closing_brace(&source, enum_line + 1);
        let variants = source[enum_line + 1..enum_end]
            .iter()
            .flat_map(|line| line.split(','))
            .map(str::trim)
            .filter(|variant| !variant.is_empty())
            .collect::<Vec<_>>();
        for required in ["NoFrames", "TableLimit"] {
            assert_eq!(
                variants
                    .iter()
                    .filter(|variant| **variant == required)
                    .count(),
                1,
                "{KERNEL_MM}: PrepareError must declare {required} exactly once and distinctly; variants={variants:?}"
            );
        }

        // F3-1/P1: pin each construction site, not just the enum names. The
        // parent-slot exhaustion cause is TableLimit; the physical allocator's
        // failure cause is NoFrames. Swapping them must turn this test red.
        let allocate_marker = "fn allocate_table(&mut self)";
        let (allocate_line, _) = only_tail(&source, allocate_marker);
        let allocate_end = closing_brace(&source, allocate_line + 1);
        let allocate_body = &source[allocate_line + 1..allocate_end];
        for (marker, cause) in [
            ("Some(self.table_count)", "the count of parent frames"),
            (
                ".ok_or(PrepareError::TableLimit)?;",
                "inventory exhaustion reports TableLimit",
            ),
            (
                "memory::alloc_zeroed_for_program().ok_or(PrepareError::NoFrames)?;",
                "allocator failure reports NoFrames",
            ),
        ] {
            assert_eq!(
                occurrences(allocate_body, marker).len(),
                1,
                "{KERNEL_MM}: allocate_table must contain exactly one {cause} marker: `{marker}`"
            );
        }

        // F3-6: pin the precedence, not just the presence. The capacity
        // check's `?` must precede the allocator call, so an allocation that
        // fails both checks reports TableLimit. The reordering mutation
        // (allocator first, capacity second) preserves every marker above and
        // used to survive the whole suite.
        let position = |needle: &str, what: &str| {
            allocate_body
                .iter()
                .position(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("{KERNEL_MM}: allocate_table lost {what}"))
        };
        let slot_line = position("Some(self.table_count)", "the count");
        let limit_line = position(
            ".ok_or(PrepareError::TableLimit)?;",
            "the TableLimit marker",
        );
        let alloc_line = position(
            "memory::alloc_zeroed_for_program().ok_or(PrepareError::NoFrames)?;",
            "the NoFrames marker",
        );
        assert!(
            slot_line < limit_line && limit_line < alloc_line,
            "{KERNEL_MM}: allocate_table must check the inventory slot before the allocator \
             (slot line {slot_line}, TableLimit line {limit_line}, NoFrames line {alloc_line})"
        );

        // Pin the behaviour as well as the names: both causes map to ENOMEM in the
        // one function that maps a page, for `mmap` and for surfaces.
        only_tail(
            &source,
            "Err(PrepareError::NoFrames | PrepareError::TableLimit) => return Err(ENOMEM),",
        );
        assert_eq!(
            occurrences(&source, "PrepareError::TableLimit").len(),
            2,
            "{KERNEL_MM}: TableLimit is made in allocate_table and answered in map_page only"
        );
        assert_eq!(
            occurrences(&source, "map_page(").len(),
            3,
            "{KERNEL_MM}: map_page, map_anonymous_page and map_surface"
        );
        // Whose frame it is after an error: `mmap` frees it, and a surface's stays
        // with the registry.
        let body = |marker: &str| {
            let (start, _) = only_tail(&source, marker);
            let end = source[start..]
                .iter()
                .position(|line| line == "}")
                .unwrap_or_else(|| panic!("{KERNEL_MM}: {marker} has no end"));
            source[start..start + end].to_vec()
        };
        let anonymous = body("fn map_anonymous_page(");
        assert_eq!(
            occurrences(&anonymous, "map_page(mm, root, page, frame)").len(),
            1
        );
        assert_eq!(occurrences(&anonymous, "if mapped.is_err() {").len(), 1);
        assert_eq!(occurrences(&anonymous, "memory::free(frame);").len(), 1);
        for of_surface in ["fn map_surface(", "fn unmap_surface(", "fn unmap_view("] {
            let body = body(of_surface);
            assert!(body.len() > 1, "{KERNEL_MM}: {of_surface} is empty");
            assert!(
                occurrences(&body, "memory::free").is_empty(),
                "{KERNEL_MM}: {of_surface} frees frames of the registry"
            );
        }
    }

    /// D-56 / packet 48: the kernel↔userland ABI version is a fourth fact
    /// pinned across kernel, userlib, mmpolicy (canonical), and the docs.
    /// The staged path needs no runtime handshake (one checkout builds both);
    /// the fetched path carries the version in the payload manifest and
    /// refuses on mismatch (fail-closed).
    #[test]
    fn abi_version_agrees_across_kernel_userlib_mmpolicy_and_docs() {
        let root = repo_root();
        let read_version = |relative: &str| -> String {
            let text = read_repo_file(&root, relative);
            for line in text.lines() {
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("pub const ABI_VERSION: u32 = ") {
                    let value = rest.trim_end_matches(';').trim();
                    if !value.is_empty() {
                        return value.to_owned();
                    }
                }
            }
            panic!("{relative}: missing `pub const ABI_VERSION: u32 = ...;`");
        };
        let kernel = read_version("kernel/src/userland/mod.rs");
        let userlib = read_version("userlib/src/lib.rs");
        let mmpolicy = read_version("mmpolicy/src/lib.rs");

        assert_eq!(
            mmpolicy, "1",
            "mmpolicy/src/lib.rs: ABI_VERSION must be the canonical literal `1` (bump only by ratified D-15 amendment)"
        );
        assert!(
            kernel == "1" || kernel == "mmpolicy::ABI_VERSION",
            "kernel/src/userland/mod.rs: ABI_VERSION must be `1` or `mmpolicy::ABI_VERSION`, got `{kernel}`"
        );
        assert_eq!(
            userlib, "1",
            "userlib/src/lib.rs: ABI_VERSION must equal the canonical mmpolicy value (got `{userlib}`)"
        );

        let doc = read_repo_file(&root, "docs/syscall-abi.md");
        assert!(
            doc.contains("`ABI_VERSION = 1`"),
            "docs/syscall-abi.md: missing `ABI_VERSION = 1` declaration (the §0 version row)"
        );
        assert!(
            doc.contains("## 0. ABI version"),
            "docs/syscall-abi.md: missing §0 ABI version section"
        );
    }

    /// Issue #9 (M9): the stdpal patch series is a build contract, not an
    /// incidental list. `user/stdpal/prepare-sysroot.sh` applies
    /// `patches/*.patch` in lexical order, so the numbers must stay
    /// contiguous and zero-padded; and patch 0007 is the S2 thread/futex/
    /// sync slice whose reviewed shape is exactly the files pinned below
    /// (renaming, reordering, or splitting it must update this list
    /// deliberately). The series lives in the sibling userland repo (D-56),
    /// read through the shared userland root like the other pins.
    #[test]
    fn stdpal_patch_series_shape_is_pinned() {
        let root = repo_root();
        let uroot = crate::lane_common::userland_root(&root)
            .expect("the userland source root (vendor copy or sibling checkout)");
        let patches = uroot.join("user/stdpal/patches");
        let mut names: Vec<String> = std::fs::read_dir(&patches)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", patches.display()))
            .map(|entry| {
                entry
                    .expect("a patch directory entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| name.ends_with(".patch"))
            .collect();
        names.sort();
        assert!(
            !names.is_empty(),
            "{}: no patch series found",
            patches.display()
        );
        // prepare-sysroot.sh applies the glob in lexical order: one
        // contiguous 0001.. run with four-digit prefixes.
        for (index, name) in names.iter().enumerate() {
            let expected = format!("{:04}-", index + 1);
            assert!(
                name.starts_with(&expected),
                "{}: patch {} is {name}, expected the {expected} prefix of a contiguous series",
                patches.display(),
                index + 1
            );
        }

        let threads = patches.join("0007-std-threads-reemplazo-s2.patch");
        let source = std::fs::read_to_string(&threads)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", threads.display()));
        let touched: Vec<&str> = source
            .lines()
            .filter_map(|line| line.strip_prefix("diff --git a/"))
            .map(|rest| {
                rest.split(" b/")
                    .next()
                    .expect("`a/` and `b/` paths in a diff header")
            })
            .collect();
        const S2_FILES: [&str; 10] = [
            "library/std/src/sys/reemplazo.rs",
            "library/std/src/sys/sync/condvar/mod.rs",
            "library/std/src/sys/sync/futex/mod.rs",
            "library/std/src/sys/sync/futex/reemplazo.rs",
            "library/std/src/sys/sync/mutex/mod.rs",
            "library/std/src/sys/sync/once/mod.rs",
            "library/std/src/sys/sync/rwlock/mod.rs",
            "library/std/src/sys/sync/thread_parking/mod.rs",
            "library/std/src/sys/thread/mod.rs",
            "library/std/src/sys/thread/reemplazo.rs",
        ];
        assert_eq!(
            touched,
            S2_FILES,
            "{}: patch 0007 must touch exactly the S2 thread/futex/sync files",
            threads.display()
        );
        assert!(
            source.contains("--- /dev/null\n+++ b/library/std/src/sys/sync/futex/reemplazo.rs"),
            "{}: patch 0007 must add the futex backend as a new file",
            threads.display()
        );
    }
}
