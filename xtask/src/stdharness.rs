//! `cargo xtask stdharness` — every host proof of the std port in one run
//! (issue #78).
//!
//! First [`stdsrc`](crate::stdsrc) (the patched `rust-src` is reproducible),
//! then each `user/stdpal/<name>-harness/run.py` of the userland checkout,
//! with `user/stdpal` as the working directory, as each script documents. A
//! step passes only with exit status 0 **and** its success line. A failed step
//! does not stop the next ones; the summary has one line per step, and any
//! failure fails the task.
//!
//! The steps run one after the other because they share the generated tree in
//! `user/stdpal/target/`: each script prepares it again, and the mutation
//! sweeps edit it. Host-only: no VM, no container. It takes minutes, so
//! `cargo xtask check` does not run it.

use super::*;
use std::collections::BTreeSet;

/// The std port's workspace, relative to the userland root.
const STDPAL: &str = "user/stdpal";
/// The suffix of every harness directory.
const SUFFIX: &str = "-harness";

/// Each harness and the first word of the line it prints on success.
const HARNESSES: [(&str, &str); 8] = [
    ("link", "LINK_HARNESS_OK"),
    ("alloc", "ALLOC_HARNESS_OK"),
    ("stdio", "STDIO_HARNESS_OK"),
    ("clock", "CLOCK_HARNESS_OK"),
    ("d5b", "D5B_HARNESS_OK"),
    ("thread", "THREAD_HARNESS_OK"),
    ("process", "PROCESS_HARNESS_OK"),
    ("pipe", "PIPE_HARNESS_OK"),
];

/// One step's name, its success line or its error, and how long it took.
struct Step {
    name: &'static str,
    result: Result<String, String>,
    elapsed: Duration,
}

pub(crate) fn stdharness(root: &Path) -> bool {
    let stdpal = match locate(root) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("STDHARNESS_FAILED: {error}");
            return false;
        }
    };
    let mut steps = vec![step("stdsrc", || crate::stdsrc::report(root))];
    for (name, marker) in HARNESSES {
        steps.push(step(name, || run_harness(root, &stdpal, name, marker)));
    }

    println!("stdharness summary:");
    for step in &steps {
        println!("{}", summary_line(step));
    }
    let failed = steps.iter().filter(|step| step.result.is_err()).count();
    if failed == 0 {
        println!("STDHARNESS_OK steps={}", steps.len());
        true
    } else {
        eprintln!("STDHARNESS_FAILED: {failed} of {} steps", steps.len());
        false
    }
}

/// Finds `user/stdpal` and refuses a harness list that is not the one on disk,
/// so a new harness cannot be left out in silence.
fn locate(root: &Path) -> Result<PathBuf, String> {
    let stdpal = crate::lane_common::userland_root(root)?.join(STDPAL);
    check_harness_list(&harness_dirs(&stdpal)?)?;
    Ok(stdpal)
}

fn harness_dirs(stdpal: &Path) -> Result<BTreeSet<String>, String> {
    let cannot_read = |error| format!("cannot read {}: {error}", stdpal.display());
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir(stdpal).map_err(cannot_read)? {
        let entry = entry.map_err(cannot_read)?;
        let file_name = entry.file_name();
        if let Some(name) = file_name.to_string_lossy().strip_suffix(SUFFIX) {
            names.insert(name.to_string());
        }
    }
    Ok(names)
}

fn check_harness_list(on_disk: &BTreeSet<String>) -> Result<(), String> {
    let known: BTreeSet<String> = HARNESSES.iter().map(|(name, _)| name.to_string()).collect();
    if *on_disk == known {
        return Ok(());
    }
    Err(format!(
        "{STDPAL} has the harnesses {on_disk:?}, this task runs {known:?}"
    ))
}

fn step(name: &'static str, run: impl FnOnce() -> Result<String, String>) -> Step {
    println!("stdharness: {name} ...");
    let started = Instant::now();
    let result = run();
    if let Err(error) = &result {
        eprintln!("stdharness: {name} failed: {error}");
    }
    Step {
        name,
        result,
        elapsed: started.elapsed(),
    }
}

/// Runs one harness and returns its success line. The harnesses read the
/// kernel's constants from this checkout, not from a sibling they guess.
/// `RUSTUP_TOOLCHAIN`, which rustup sets for `cargo xtask`, would win over the
/// nightly that `user/stdpal/rust-toolchain.toml` pins, so it is removed.
fn run_harness(root: &Path, stdpal: &Path, name: &str, marker: &str) -> Result<String, String> {
    let script = format!("{name}{SUFFIX}/run.py");
    let output = Command::new("python3")
        .arg(&script)
        .current_dir(stdpal)
        .env("REEMPLAZO_KERNEL_REPO", root)
        .env_remove("RUSTUP_TOOLCHAIN")
        .output()
        .map_err(|error| format!("cannot run python3 {script}: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    verdict(output.status.success(), &stdout, marker).map_err(|reason| {
        format!(
            "python3 {script}: {reason} ({})\n{}{}",
            output.status,
            stdout,
            String::from_utf8_lossy(&output.stderr).trim_end()
        )
    })
}

/// A harness passed only if it exited with 0 and printed its success line.
fn verdict(success: bool, stdout: &str, marker: &str) -> Result<String, String> {
    if !success {
        return Err("it failed".to_string());
    }
    stdout
        .lines()
        .find(|line| line.split_whitespace().next() == Some(marker))
        .map(str::to_string)
        .ok_or_else(|| format!("it did not print {marker}"))
}

fn summary_line(step: &Step) -> String {
    let seconds = step.elapsed.as_secs();
    match &step.result {
        Ok(line) => format!("  PASS {:<7} {seconds:>4}s  {line}", step.name),
        Err(error) => {
            let reason = error.lines().next().unwrap_or_default();
            format!("  FAIL {:<7} {seconds:>4}s  {reason}", step.name)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: &str = "test result: ok. 13 passed;\nD5B_HARNESS_OK tests=13\n";

    #[test]
    fn a_harness_passes_with_exit_zero_and_its_line() {
        assert_eq!(
            verdict(true, OUTPUT, "D5B_HARNESS_OK"),
            Ok("D5B_HARNESS_OK tests=13".to_string())
        );
    }

    #[test]
    fn a_failed_exit_is_red_even_with_the_line() {
        assert!(verdict(false, OUTPUT, "D5B_HARNESS_OK").is_err());
    }

    #[test]
    fn exit_zero_without_the_exact_marker_is_red() {
        assert!(verdict(true, "", "D5B_HARNESS_OK").is_err());
        assert!(verdict(true, "D5B_HARNESS_OKAY\n", "D5B_HARNESS_OK").is_err());
        assert!(verdict(true, "no D5B_HARNESS_OK\n", "D5B_HARNESS_OK").is_err());
    }

    #[test]
    fn a_missing_or_an_unknown_harness_is_refused() {
        let known: BTreeSet<String> = HARNESSES.iter().map(|(name, _)| name.to_string()).collect();
        assert!(check_harness_list(&known).is_ok());

        let mut missing = known.clone();
        missing.remove("clock");
        assert!(check_harness_list(&missing).is_err());

        let mut unknown = known;
        unknown.insert("socket".to_string());
        assert!(check_harness_list(&unknown).is_err());
    }
}
