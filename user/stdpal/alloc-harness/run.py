#!/usr/bin/env python3
"""Compile and prove the exact generated Reemplazo std allocator.

Run from user/stdpal/ with:

    python3 alloc-harness/run.py

The generated rust-src tree and all binaries/logs stay under target/. The
tracked PAL patch and this harness are never edited by the mutation sweep.
"""

from __future__ import annotations

import os
from pathlib import Path
import re
import shlex
import subprocess
import sys

STDPAL = Path(__file__).resolve().parent.parent
REPO = STDPAL.parent.parent
OUT = STDPAL / "target" / "alloc-harness"
LOGS = OUT / "logs"
PAL = STDPAL / "target/stdpal/rust-src/library/std/src/sys/alloc/reemplazo.rs"
MM_POLICY = REPO / "mmpolicy/src/lib.rs"
KERNEL_MEMORY = REPO / "kernel/src/memory.rs"


def run(command: list[str], log: Path, expected: int | None = 0) -> subprocess.CompletedProcess[str]:
    printable = shlex.join(command)
    result = subprocess.run(
        command,
        cwd=STDPAL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        env={key: value for key, value in os.environ.items() if key != "REEMPLAZO_HARNESS_ABORT"},
        check=False,
    )
    log.parent.mkdir(parents=True, exist_ok=True)
    log.write_text(
        f"$ {printable}\n{result.stdout}\n[exit {result.returncode}]\n",
        encoding="utf-8",
    )
    if expected is not None and result.returncode != expected:
        print(result.stdout, end="", file=sys.stderr)
        raise RuntimeError(f"{printable}: exit {result.returncode}, expected {expected}; see {log}")
    return result


def source_constant(source: str, name: str) -> tuple[int, int]:
    match = re.search(
        rf"^\s*(?:pub\s+)?const\s+{re.escape(name)}\s*:\s*(?:usize|u64)\s*=\s*(\d+)\s*;",
        source,
        flags=re.MULTILINE,
    )
    if match is None:
        raise RuntimeError(f"cannot re-read integer constant {name}")
    return int(match.group(1)), source.count("\n", 0, match.start()) + 1


def scaled_page_constant(source: str, name: str) -> tuple[int, int]:
    match = re.search(
        rf"^pub\s+const\s+{re.escape(name)}\s*:\s*u64\s*=\s*(\d+)\s*\*\s*PAGE_SIZE\s*;",
        source,
        flags=re.MULTILINE,
    )
    if match is None:
        raise RuntimeError(f"cannot re-read page-scaled constant {name}")
    return int(match.group(1)), source.count("\n", 0, match.start()) + 1


def max_pt_frames(span: int) -> int:
    pt_span = 512 * 4096
    if span == 0:
        return 0
    return (pt_span - 1 + span - 1) // pt_span + 1


def generate_caps() -> dict[str, int]:
    policy = MM_POLICY.read_text(encoding="utf-8")
    memory = KERNEL_MEMORY.read_text(encoding="utf-8")
    page_size, page_line = source_constant(policy, "PAGE_SIZE")
    pages_per_mapping, mapping_line = source_constant(policy, "MAX_PAGES_PER_MAPPING")
    live_pages, live_line = source_constant(policy, "MAX_LIVE_PAGES")
    live_vmas, vma_line = source_constant(policy, "MAX_LIVE_VMAS")
    window_pages, window_line = scaled_page_constant(policy, "MAX_WINDOW_SPAN")
    surface_pages, _ = source_constant(policy, "MAX_SURFACE_PAGES_PER_PROCESS")
    user_pages, user_pages_line = source_constant(memory, "MAX_USER_PAGES")
    user_tables, user_tables_line = source_constant(memory, "MAX_USER_TABLES")

    # MAX_TABLE_FRAMES_PER_PROCESS is derived, not a literal. Pin the current
    # expression's inputs before reproducing max_pt_frames_for_span over their
    # combined adjacent extent (mmpolicy/src/lib.rs:483-511).
    for required in (
        "pub const MAX_TABLE_FRAMES_PER_PROCESS",
        "max_table_frames_for_adjacent_spans(",
        "MAX_SURFACE_PAGES_PER_PROCESS as u64 * PAGE_SIZE",
    ):
        if required not in policy:
            raise RuntimeError(f"table-frame derivation changed: missing {required!r}")
    table_frames = max_pt_frames((window_pages + surface_pages) * page_size)

    caps = {
        "PAGE_SIZE": page_size,
        "MAX_PAGES_PER_MAPPING": pages_per_mapping,
        "MAX_MAPPING_BYTES": pages_per_mapping * page_size,
        "MAX_LIVE_PAGES": live_pages,
        "MAX_LIVE_VMAS": live_vmas,
        "MAX_WINDOW_SPAN": window_pages * page_size,
        "MAX_TABLE_FRAMES_PER_PROCESS": table_frames,
        "MAX_USER_PAGES": user_pages,
        "MAX_USER_TABLES": user_tables,
    }
    lines = [
        "// Generated from the live tree by alloc-harness/run.py; do not edit.",
        f"const PAGE_SIZE: usize = {page_size}; // mmpolicy/src/lib.rs:{page_line}",
        f"const MAX_PAGES_PER_MAPPING: usize = {pages_per_mapping}; // mmpolicy/src/lib.rs:{mapping_line}",
        f"const MAX_MAPPING_BYTES: usize = {pages_per_mapping * page_size}; // mmpolicy/src/lib.rs:93 (derived)",
        f"const MAX_LIVE_PAGES: usize = {live_pages}; // mmpolicy/src/lib.rs:{live_line}",
        f"const MAX_LIVE_VMAS: usize = {live_vmas}; // mmpolicy/src/lib.rs:{vma_line}",
        f"const MAX_WINDOW_SPAN: usize = {window_pages * page_size}; // mmpolicy/src/lib.rs:{window_line}",
        f"const MAX_TABLE_FRAMES_PER_PROCESS: usize = {table_frames}; // mmpolicy/src/lib.rs:483-511 (derived)",
        f"const MAX_USER_PAGES: usize = {user_pages}; // kernel/src/memory.rs:{user_pages_line}",
        f"const MAX_USER_TABLES: usize = {user_tables}; // kernel/src/memory.rs:{user_tables_line}",
        "",
    ]
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "caps.rs").write_text("\n".join(lines), encoding="utf-8")
    print(
        "CAPS "
        + " ".join(f"{name.lower()}={value}" for name, value in caps.items()),
        flush=True,
    )
    return caps


def compile_command(binary: Path, harness_cfg: bool = True) -> list[str]:
    command = [
        "rustc",
        "--edition=2024",
        "--test",
        "-D",
        "warnings",
    ]
    if harness_cfg:
        command += ["--cfg", "reemplazo_harness"]
    command += [
        "--check-cfg=cfg(reemplazo_harness)",
        "--check-cfg=cfg(test)",
        "--target",
        "x86_64-apple-darwin",
        "-o",
        str(binary.relative_to(STDPAL)),
        "alloc-harness/harness.rs",
    ]
    return command


def replace_once(source: str, old: str, new: str) -> str:
    if source.count(old) != 1:
        raise RuntimeError(f"mutation anchor count is {source.count(old)}, expected 1: {old!r}")
    return source.replace(old, new, 1)


def mutations(original: str) -> list[tuple[str, str | None, str]]:
    round_down = replace_once(
        original,
        "layout\n        .size()\n        .checked_add(PAGE_SIZE - 1)?\n        .checked_div(PAGE_SIZE)?\n        .checked_mul(PAGE_SIZE)",
        "layout\n        .size()\n        .checked_div(PAGE_SIZE)?\n        .checked_mul(PAGE_SIZE)",
    )
    no_alignment_check = replace_once(
        original,
        "if layout.size() == 0 || layout.align() > PAGE_SIZE {",
        "if layout.size() == 0 {",
    )
    wrong_unmap = replace_once(
        original,
        "    let result = unsafe { reemplazo_syscall(NR_MUNMAP, ptr as u64, mapped_len as u64) };",
        "    let _ = mapped_len;\n"
        "    let result = unsafe { reemplazo_syscall(NR_MUNMAP, ptr as u64, layout.size() as u64) };",
    )
    ignored_munmap = replace_once(
        original,
        "    if result != 0 {\n"
        "        // A rejected release means the accounting is already wrong. Aborting\n"
        "        // is mandatory: ignoring it would leak or permit a double free.\n"
        "        fatal();\n"
        "    }",
        "    if result != 0 {\n"
        "        // Mutation: deliberately swallow the failed release.\n"
        "    }",
    )
    nonnull_zero = replace_once(
        original,
        "    if layout.size() == 0 {\n        return ptr::null_mut();\n    }",
        "    if layout.size() == 0 {\n        return layout.dangling_ptr().as_ptr();\n    }",
    )
    fresh_realloc_zero = replace_once(
        original,
        "    if new_size == 0 || ptr.is_null() {\n        return ptr::null_mut();\n    }",
        "    if new_size == 0 {\n"
        "        let replacement = Layout::from_size_align(1, layout.align()).unwrap();\n"
        "        // SAFETY: this mutation deliberately returns a fresh mapping.\n"
        "        return unsafe { alloc(replacement) };\n"
        "    }\n"
        "    if ptr.is_null() {\n        return ptr::null_mut();\n    }",
    )
    return [
        ("non_harness_arm", None, "length_classes_use_rounded_mmap_and_munmap"),
        ("round_down", round_down, "length_classes_use_rounded_mmap_and_munmap"),
        ("drop_alignment_check", no_alignment_check, "alignment_coverage_and_refusal"),
        ("exact_size_unmap", wrong_unmap, "length_classes_use_rounded_mmap_and_munmap"),
        ("ignore_munmap_result", ignored_munmap, "fatal_refusals_abort_without_unwind"),
        ("nonnull_zero_size", nonnull_zero, "zero_size_and_zeroed_allocation"),
        ("fresh_pointer_realloc_zero", fresh_realloc_zero, "realloc_zero_is_defensive_and_preserves_old"),
    ]


def main() -> int:
    OUT.mkdir(parents=True, exist_ok=True)
    prepared = run(["./prepare-sysroot.sh"], LOGS / "prepare.log")
    expected_library = (STDPAL / "target/stdpal/rust-src/library").resolve()
    if Path(prepared.stdout.strip()).resolve() != expected_library:
        raise RuntimeError(f"preparer returned unexpected path: {prepared.stdout!r}")
    if not PAL.is_file():
        raise RuntimeError(f"generated PAL is missing: {PAL}")
    generate_caps()

    original = PAL.read_text(encoding="utf-8")
    try:
        binary = OUT / "alloc-harness"
        compile_result = run(compile_command(binary), LOGS / "compile.log")
        print(f"COMPILE exit={compile_result.returncode} command={shlex.join(compile_command(binary))}")
        main_result = run(
            [str(binary), "--test-threads=1", "--nocapture"],
            LOGS / "tests.log",
        )
        print(main_result.stdout, end="", flush=True)
        if "test result: ok. 17 passed;" not in main_result.stdout:
            raise RuntimeError("main harness did not run exactly 17 passing tests")

        for name, mutated, test_name in mutations(original):
            PAL.write_text(original if mutated is None else mutated, encoding="utf-8")
            mutant_binary = OUT / f"mutant-{name}"
            run(
                compile_command(mutant_binary, harness_cfg=mutated is not None),
                LOGS / f"mutation-{name}-compile.log",
            )
            result = run(
                [str(mutant_binary), "--exact", test_name, "--nocapture", "--test-threads=1"],
                LOGS / f"mutation-{name}.log",
                expected=None,
            )
            if result.returncode == 0:
                raise RuntimeError(f"mutation {name} survived: harness exited 0")
            if test_name not in result.stdout:
                raise RuntimeError(
                    f"mutation {name} failed without executing its intended probe {test_name}; "
                    f"see {LOGS / f'mutation-{name}.log'}"
                )
            print(
                f"MUTATION name={name} intended_test={test_name} exit={result.returncode} SURVIVORS=0",
                flush=True,
            )
    finally:
        PAL.write_text(original, encoding="utf-8")

    if PAL.read_text(encoding="utf-8") != original:
        raise RuntimeError("generated PAL was not restored after the mutation sweep")
    print("ALLOC_HARNESS_OK tests=17 mutations=7 survivors=0")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(f"ALLOC_HARNESS_FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)
