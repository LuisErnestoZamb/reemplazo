//! Host-side structural guard for the ring-3 compositor install proof.
//!
//! The kernel is cross-built rather than host-tested, so this source-reading
//! test pins the install's position in `load::boot_proof` and the reporting of
//! every install outcome. It is deliberately a structural guard, not a Rust
//! parser or a substitute for the operator's runtime lanes.

#[cfg(test)]
mod tests {
    use crate::repo_root;

    const LOAD_RS: &str = "kernel/src/userland/load.rs";

    fn position(haystack: &str, needle: &str, context: &str) -> usize {
        haystack
            .find(needle)
            .unwrap_or_else(|| panic!("{context}: missing {needle:?}"))
    }

    /// Return the body of the first brace-delimited block after `anchor`.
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

    fn report_arm<'a>(report: &'a str, variant: &str) -> &'a str {
        let anchor = format!("UserCompositorInstall::{variant}");
        let anchor_at = position(report, &anchor, "report_user_compositor");
        let after_anchor = &report[anchor_at + anchor.len()..];
        let open = position(after_anchor, "{", "report_user_compositor");
        assert!(
            after_anchor[..open].contains("=>"),
            "report_user_compositor: {anchor} is not a match arm"
        );
        block_after(report, &anchor, "report_user_compositor")
    }

    fn enum_variants(enum_body: &str) -> Vec<&str> {
        enum_body
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                if line.is_empty() || line.starts_with("//") || line.starts_with('#') {
                    return None;
                }
                let name = line
                    .split(|character: char| !(character.is_alphanumeric() || character == '_'))
                    .next()
                    .unwrap_or_default();
                name.chars()
                    .next()
                    .is_some_and(char::is_uppercase)
                    .then_some(name)
            })
            .collect()
    }

    #[test]
    fn user_compositor_install_order_and_reporting_are_pinned() {
        let source = std::fs::read_to_string(repo_root().join(LOAD_RS))
            .unwrap_or_else(|error| panic!("failed to read {LOAD_RS}: {error}"));

        let boot = block_after(&source, "fn boot_proof(mirror: bool)", "load::boot_proof");
        // Packet 52 B2: the mirror enable sits inside the caller's `mirror`
        // gate, so desktop mode can hand the whole panel to the compositor.
        let gate = position(boot, "if mirror {", "load::boot_proof mirror gate");
        let enable = position(
            boot,
            "crate::fb::enable_mirror()",
            "load::boot_proof mirror enable",
        );
        assert!(
            gate < enable,
            "the mirror enable must sit inside the `if mirror` gate"
        );
        let hello = position(boot, "module::hello_bytes()", "load::boot_proof");
        let early_return = hello
            + position(
                &boot[hello..],
                "return;",
                "load::boot_proof hello-module early return",
            );
        let install = position(boot, "install_user_compositor()", "load::boot_proof");
        let load = position(
            boot,
            "match load(raw, memory::stack_size_now())",
            "load::boot_proof",
        );
        assert_eq!(
            boot.matches("install_user_compositor()").count(),
            1,
            "load::boot_proof must install the compositor exactly once"
        );
        assert!(
            hello < early_return && early_return < install,
            "the compositor install must follow the no-hello-module early return"
        );
        assert!(
            install < load,
            "the compositor install must precede load(raw)"
        );

        let enum_body = block_after(
            &source,
            "enum UserCompositorInstall",
            "UserCompositorInstall",
        );
        let variants = enum_variants(enum_body);
        assert!(
            variants.contains(&"AlreadyInstalled"),
            "UserCompositorInstall lost its AlreadyInstalled variant"
        );

        let report = block_after(
            &source,
            "fn report_user_compositor",
            "report_user_compositor",
        );
        for variant in variants {
            report_arm(report, variant);
        }

        let already = report_arm(report, "AlreadyInstalled");
        assert!(
            !already.trim().is_empty(),
            "the AlreadyInstalled arm regressed to a silent => {{}} arm"
        );
        assert!(
            already.contains("serial_println!(\"gfx: ring-3 compositor already installed\")"),
            "the AlreadyInstalled arm must print its non-marker serial line"
        );
        assert!(
            !already.contains("_OK"),
            "the AlreadyInstalled diagnostic must not grow a lane marker chain"
        );
    }
}
