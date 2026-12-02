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

    fn read_repo_file(root: &Path, relative: &str) -> String {
        std::fs::read_to_string(root.join(relative))
            .unwrap_or_else(|error| panic!("failed to read {relative}: {error}"))
    }

    #[derive(Default)]
    struct CodeNormalizer {
        block_comment_depth: usize,
        in_string: bool,
        raw_string_hashes: Option<usize>,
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
        fn strip_comments(&mut self, line: &str) -> String {
            let bytes = line.as_bytes();
            let mut code = String::with_capacity(line.len());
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
                        code.push_str(&line[index..end]);
                        index = end;
                        self.raw_string_hashes = None;
                    } else {
                        code.push_str(&line[index..]);
                        index = bytes.len();
                    }
                    continue;
                }
                if self.in_string {
                    if let Some(end) = quoted_end(line, index, b'"') {
                        code.push_str(&line[index..end]);
                        index = end;
                        self.in_string = false;
                    } else {
                        code.push_str(&line[index..]);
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
                    index += 2;
                    continue;
                }
                if let Some((content_start, hashes)) = raw_string_prefix(line, index) {
                    code.push_str(&line[index..content_start]);
                    index = content_start;
                    self.raw_string_hashes = Some(hashes);
                    continue;
                }
                if bytes[index] == b'"' {
                    code.push('"');
                    index += 1;
                    self.in_string = true;
                    continue;
                }
                if bytes[index] == b'\''
                    && !lifetime_at(line, index)
                    && let Some(end) = quoted_end(line, index + 1, b'\'')
                {
                    code.push_str(&line[index..end]);
                    index = end;
                    continue;
                }
                let length = next_char_len(line, index);
                code.push_str(&line[index..index + length]);
                index += length;
            }
            code
        }

        fn normalize_line(&mut self, line: &str) -> String {
            let code = self.strip_comments(line);
            strip_leading_attributes(&code)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        }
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

    fn strip_keyword<'a>(code: &'a str, keyword: &str) -> Option<&'a str> {
        let rest = code.strip_prefix(keyword)?;
        if rest
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            None
        } else {
            Some(rest)
        }
    }

    fn constant_declaration_rest(code: &str) -> Option<&str> {
        let rest = if let Some(after_pub) = strip_keyword(code, "pub") {
            let after_pub = after_pub.trim_start();
            if after_pub.starts_with('(') {
                after_pub.split_once(')')?.1.trim_start()
            } else {
                after_pub
            }
        } else {
            code
        };
        Some(strip_keyword(rest, "const")?.trim_start())
    }

    fn leading_identifier(code: &str) -> &str {
        let end = code
            .find(|character: char| !character.is_ascii_alphanumeric() && character != '_')
            .unwrap_or(code.len());
        &code[..end]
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
            let declaration = &normalized[index];
            let Some(rest) = constant_declaration_rest(declaration) else {
                continue;
            };
            let mut name = leading_identifier(rest);
            if name.is_empty() && rest.is_empty() {
                name = normalized[index + 1..]
                    .iter()
                    .find(|line| !line.is_empty())
                    .map(|line| leading_identifier(line))
                    .unwrap_or("");
            }
            if !name.starts_with("NR_") {
                continue;
            }
            if !declaration.starts_with("pub const NR_") {
                panic!(
                    "unsupported syscall constant declaration at {}:{line_number}: expected exactly `pub const NR_<NAME>: u64 = <N>;`, original `{original}`, normalised `{declaration}`; write the declaration on one line with unrestricted `pub`, type `u64`, and a decimal value",
                    display_path.display()
                );
            }
            let malformed = || {
                format!(
                    "malformed syscall constant at {}:{line_number}: expected `pub const NR_<NAME>: u64 = <N>;`, original `{original}`, normalised `{declaration}`",
                    display_path.display()
                )
            };
            let (name, value) = declaration
                .strip_prefix("pub const ")
                .and_then(|rest| rest.split_once(':'))
                .unwrap_or_else(|| panic!("{}", malformed()));
            let value = value
                .trim()
                .strip_prefix("u64")
                .and_then(|rest| rest.trim_start().strip_prefix('='))
                .and_then(|rest| rest.trim().strip_suffix(';'))
                .unwrap_or_else(|| panic!("{}", malformed()));
            let number = value
                .trim()
                .parse::<u64>()
                .unwrap_or_else(|_| panic!("{}", malformed()));
            assert!(
                name.starts_with("NR_")
                    && name.len() > 3
                    && name.bytes().all(|byte| byte.is_ascii_uppercase()
                        || byte.is_ascii_digit()
                        || byte == b'_'),
                "{}",
                malformed()
            );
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

    /// The live syscall numbers and names are one contract across kernel
    /// dispatch, the userlib mirror, and docs/syscall-abi.md §4. A new number or
    /// name must be mirrored in the same change; only the two explicitly listed
    /// filesystem naming divergences are tolerated.
    #[test]
    fn live_syscall_numbers_agree_across_kernel_userlib_and_docs() {
        let root = repo_root();
        let kernel = kernel_constants(&root);
        let userlib = parse_constants(&root, &root.join(USERLIB));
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

    /// The prose summary is a second, human-facing statement of the table's
    /// size and lower/upper bounds. Its wording may change, but deleting it or
    /// leaving stale count/range values after adding a syscall is ABI drift.
    #[test]
    fn syscall_abi_doc_summary_line_matches_the_table() {
        let root = repo_root();
        let text = read_repo_file(&root, SYSCALL_DOC);
        let lines = text.lines().collect::<Vec<_>>();
        let header = doc_table_header(&lines);
        let before_table = lines[..header].join("\n");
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
}
