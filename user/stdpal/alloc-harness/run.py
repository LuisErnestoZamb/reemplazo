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
KERNEL_SYSCALL = REPO / "kernel/src/userland/syscall.rs"
TABLE_FRAME_CAP = "MAX_TABLE_FRAMES_PER_PROCESS"
TABLE_FRAME_REQUIRED = "MAX_TABLE_FRAMES_REQUIRED"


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


def table_frame_caps(host: str) -> tuple[int, int]:
    """Read the compiled policy value and its independently calculated need."""
    result = run(
        [
            "cargo",
            "run",
            "--quiet",
            "--manifest-path",
            str(REPO / "Cargo.toml"),
            "-p",
            "mmpolicy",
            "--bin",
            "stdpal-caps",
            "--target",
            host,
        ],
        LOGS / "mmpolicy-caps.log",
    )
    values: dict[str, int] = {}
    for line in result.stdout.splitlines():
        name, separator, value = line.partition("=")
        if not separator or name not in {TABLE_FRAME_CAP, TABLE_FRAME_REQUIRED}:
            raise RuntimeError(f"unexpected mmpolicy caps output: {line!r}")
        if name in values or not value.isdecimal():
            raise RuntimeError(f"invalid mmpolicy caps output: {line!r}")
        values[name] = int(value)
    if set(values) != {TABLE_FRAME_CAP, TABLE_FRAME_REQUIRED}:
        raise RuntimeError(f"incomplete mmpolicy caps output: {result.stdout!r}")
    cap = values[TABLE_FRAME_CAP]
    required = values[TABLE_FRAME_REQUIRED]
    if cap != required:
        raise RuntimeError(
            f"table-frame cap {cap} does not match the policy's required inventory {required}"
        )
    return cap, required


def generate_caps(host: str) -> dict[str, int]:
    policy = MM_POLICY.read_text(encoding="utf-8")
    memory = KERNEL_MEMORY.read_text(encoding="utf-8")
    syscall = KERNEL_SYSCALL.read_text(encoding="utf-8")
    page_size, page_line = source_constant(policy, "PAGE_SIZE")
    pages_per_mapping, mapping_line = source_constant(policy, "MAX_PAGES_PER_MAPPING")
    live_pages, live_line = source_constant(policy, "MAX_LIVE_PAGES")
    live_vmas, vma_line = source_constant(policy, "MAX_LIVE_VMAS")
    window_pages, window_line = scaled_page_constant(policy, "MAX_WINDOW_SPAN")
    user_pages, user_pages_line = source_constant(memory, "MAX_USER_PAGES")
    user_tables, user_tables_line = source_constant(memory, "MAX_USER_TABLES")
    nr_mmap, nr_mmap_line = source_constant(syscall, "NR_MMAP")
    nr_munmap, nr_munmap_line = source_constant(syscall, "NR_MUNMAP")
    table_frames, table_frames_required = table_frame_caps(host)

    caps = {
        "PAGE_SIZE": page_size,
        "MAX_PAGES_PER_MAPPING": pages_per_mapping,
        "MAX_MAPPING_BYTES": pages_per_mapping * page_size,
        "MAX_LIVE_PAGES": live_pages,
        "MAX_LIVE_VMAS": live_vmas,
        "MAX_WINDOW_SPAN": window_pages * page_size,
        "MAX_TABLE_FRAMES_PER_PROCESS": table_frames,
        "MAX_TABLE_FRAMES_REQUIRED": table_frames_required,
        "MAX_USER_PAGES": user_pages,
        "MAX_USER_TABLES": user_tables,
        "NR_MMAP": nr_mmap,
        "NR_MUNMAP": nr_munmap,
    }
    lines = [
        "// Generated from the live tree by alloc-harness/run.py; do not edit.",
        f"const PAGE_SIZE: usize = {page_size}; // mmpolicy/src/lib.rs:{page_line}",
        f"const MAX_PAGES_PER_MAPPING: usize = {pages_per_mapping}; // mmpolicy/src/lib.rs:{mapping_line}",
        f"const MAX_MAPPING_BYTES: usize = {pages_per_mapping * page_size}; // mmpolicy/src/lib.rs:93 (derived)",
        f"const MAX_LIVE_PAGES: usize = {live_pages}; // mmpolicy/src/lib.rs:{live_line}",
        f"const MAX_LIVE_VMAS: usize = {live_vmas}; // mmpolicy/src/lib.rs:{vma_line}",
        f"const MAX_WINDOW_SPAN: usize = {window_pages * page_size}; // mmpolicy/src/lib.rs:{window_line}",
        f"const MAX_TABLE_FRAMES_PER_PROCESS: usize = {table_frames}; // compiled from mmpolicy",
        f"const MAX_TABLE_FRAMES_REQUIRED: usize = {table_frames_required}; // mmpolicy::max_table_frames_for_adjacent_spans",
        f"const MAX_USER_PAGES: usize = {user_pages}; // kernel/src/memory.rs:{user_pages_line}",
        f"const MAX_USER_TABLES: usize = {user_tables}; // kernel/src/memory.rs:{user_tables_line}",
        f"const NR_MMAP: u64 = {nr_mmap}; // kernel/src/userland/syscall.rs:{nr_mmap_line}",
        f"const NR_MUNMAP: u64 = {nr_munmap}; // kernel/src/userland/syscall.rs:{nr_munmap_line}",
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


def assert_pal_constants(source: str, caps: dict[str, int]) -> None:
    for name, rust_type in (("PAGE_SIZE", "usize"), ("NR_MMAP", "u64"), ("NR_MUNMAP", "u64")):
        declaration = f"const {name}: {rust_type} = {caps[name]};"
        if source.count(declaration) != 1:
            raise RuntimeError(
                f"generated PAL does not contain exactly one live-tree declaration {declaration!r}"
            )


def host_triple() -> str:
    result = run(["rustc", "-vV"], LOGS / "host.log")
    hosts = [line.removeprefix("host: ") for line in result.stdout.splitlines() if line.startswith("host: ")]
    if len(hosts) != 1 or not hosts[0].strip():
        raise RuntimeError(f"cannot derive one rustc host triple: {result.stdout!r}")
    return hosts[0].strip()


def compile_command(binary: Path, host: str, harness_cfg: bool = True) -> list[str]:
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
        host,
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
    no_null_release_check = replace_once(
        original,
        "    if ptr.is_null() {\n        fatal();\n    }\n",
        "    // Mutation: deliberately forward a null release to the fake kernel.\n",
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
        ("drop_null_release_check", no_null_release_check, "fatal_refusals_abort_without_unwind"),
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
    host = host_triple()
    caps = generate_caps(host)

    original = PAL.read_text(encoding="utf-8")
    assert_pal_constants(original, caps)
    mutation_cases = mutations(original)
    try:
        binary = OUT / "alloc-harness"
        compile_result = run(compile_command(binary, host), LOGS / "compile.log")
        print(f"COMPILE exit={compile_result.returncode} command={shlex.join(compile_command(binary, host))}")
        main_result = run(
            [str(binary), "--test-threads=1", "--nocapture"],
            LOGS / "tests.log",
        )
        print(main_result.stdout, end="", flush=True)
        if "test result: ok. 17 passed;" not in main_result.stdout:
            raise RuntimeError("main harness did not run exactly 17 passing tests")

        for name, mutated, test_name in mutation_cases:
            PAL.write_text(original if mutated is None else mutated, encoding="utf-8")
            mutant_binary = OUT / f"mutant-{name}"
            run(
                compile_command(mutant_binary, host, harness_cfg=mutated is not None),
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
    print(f"ALLOC_HARNESS_OK tests=17 mutations={len(mutation_cases)} survivors=0")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(f"ALLOC_HARNESS_FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)
