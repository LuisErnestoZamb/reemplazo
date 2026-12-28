//! Host-side source projection for D-27's kernel-only release path.
//!
//! The kernel is never host-tested (D-11), so this test reads `sys_unmap`
//! structurally: a live but never-mapped surface must be retired and return
//! zero, while `find` remains the stale-handle `EINVAL` path. `retire` itself
//! is also projected: the generation advance and the single frame release are
//! what keep every old handle failing closed after a slot is reused. Needles
//! are matched within individual physical lines, never across an artificial
//! join.

#[cfg(test)]
mod tests {
    use crate::repo_root;

    const SURFACE_RS: &str = "kernel/src/userland/gfx_surface.rs";

    fn position(haystack: &str, needle: &str, context: &str) -> usize {
        haystack
            .find(needle)
            .unwrap_or_else(|| panic!("{context}: missing {needle:?}"))
    }

    /// Return the body of the first brace-delimited block after `anchor`.
    /// No source line numbers are significant.
    fn block_after<'a>(source: &'a str, anchor: &str, context: &str) -> &'a str {
        let anchor_at = position(source, anchor, context);
        let after_anchor = &source[anchor_at + anchor.len()..];
        let open = position(after_anchor, "{", context);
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

    /// Strip `//` comments and normalize whitespace within each physical
    /// line. Lines stay separate so a statement cannot match across two lines.
    fn code_lines(source: &str) -> Vec<String> {
        source
            .lines()
            .map(|line| {
                line.split_once("//")
                    .map_or(line, |(code, _)| code)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|line| !line.is_empty())
            .collect()
    }

    fn only_occurrence(lines: &[String], needle: &str, context: &str) -> (usize, usize) {
        let found = lines
            .iter()
            .enumerate()
            .flat_map(|(line_index, line)| {
                line.match_indices(needle)
                    .map(move |(column, _)| (line_index, column))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            found.len(),
            1,
            "{context}: expected exactly one {needle:?}, found {}",
            found.len()
        );
        found[0]
    }

    #[test]
    fn never_mapped_release_retires_and_returns_zero() {
        let source = std::fs::read_to_string(repo_root().join(SURFACE_RS))
            .unwrap_or_else(|error| panic!("failed to read {SURFACE_RS}: {error}"));
        let unmap = block_after(&source, "fn sys_unmap(handle: i64) -> i64", "sys_unmap");
        let unmap_lines = code_lines(unmap);
        only_occurrence(
            &unmap_lines,
            "Err(errno) => return errno,",
            "sys_unmap stale-handle propagation",
        );

        let never_mapped = block_after(unmap, "if !surface.mapped", "sys_unmap never-mapped arm");
        let branch = code_lines(never_mapped);
        let retire = only_occurrence(&branch, "retire(entry);", "sys_unmap never-mapped arm");
        let success = only_occurrence(&branch, "return 0;", "sys_unmap never-mapped arm");
        assert!(
            retire < success,
            "sys_unmap must retire a never-mapped surface before returning success"
        );
        assert!(
            branch.iter().all(|line| !line.contains("EINVAL")),
            "sys_unmap's never-mapped arm must not return EINVAL"
        );

        let find = block_after(
            &source,
            "fn find(state: &mut RegistryState, handle: i64, pid: u32)",
            "find",
        );
        let stale = block_after(
            find,
            "if entry.generation != generation",
            "find stale-handle arm",
        );
        only_occurrence(
            &code_lines(stale),
            "return Err(EINVAL);",
            "find stale-handle arm",
        );
        only_occurrence(
            &code_lines(find),
            "let owner = entry.surface.as_ref().ok_or(EINVAL)?.owner;",
            "find empty-slot arm",
        );
    }

    #[test]
    fn retire_advances_the_generation_and_frees_the_frames_once() {
        let source = std::fs::read_to_string(repo_root().join(SURFACE_RS))
            .unwrap_or_else(|error| panic!("failed to read {SURFACE_RS}: {error}"));
        let retire = block_after(&source, "fn retire(entry: &mut Entry)", "retire");
        let lines = code_lines(retire);
        let unused = only_occurrence(
            &lines,
            "if let Some(surface) = entry.surface.take() {",
            "retire slot mark",
        );
        let generation = only_occurrence(
            &lines,
            "entry.generation = entry.generation.saturating_add(1);",
            "retire generation advance",
        );
        let release = only_occurrence(&lines, "drop(surface);", "retire frame release");
        assert!(
            unused < generation && generation < release,
            "retire must mark the slot unused and advance the generation before freeing the frames"
        );
        let end = block_after(&source, "impl Drop for Owned", "a surface's end");
        only_occurrence(&code_lines(end), "release_frames(self);", "a surface's end");
    }

    #[test]
    fn projection_needles_cannot_cross_physical_lines() {
        let lines = code_lines("retire(\nentry);\nreturn\n0;");
        assert_eq!(lines, ["retire(", "entry);", "return", "0;"]);
        assert!(
            lines.iter().all(|line| !line.contains("retire(entry);")),
            "a split statement must not match through an artificial line join"
        );
        assert!(
            lines.iter().all(|line| !line.contains("return 0;")),
            "a split return must not match through an artificial line join"
        );
    }
}
