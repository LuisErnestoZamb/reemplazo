# 43 — Kernel ISA Scan Gate

**Status**: DONE ✓ | **Author**: Laguna XS 2.1 (nvidia/poolside/laguna-xs-2.1) | **Reviewer**: Kimi K3.1 Pro (pending)

## The Gap

The kernel ELF (`target/x86_64-unknown-none/release/kernel`) was never ISA-scanned. The repository's single scanner (`xtask/src/stdhello_test.rs::scan_isa`) only checked the `user/stdhello` ELF. This left the actual bootable kernel code unvalidated against the x86-64-v1 baseline.

## The Fix

One policy for both artifacts: the Rust scanner in `xtask/src/stdhello_test.rs` is now the **single ISA implementation** used by BOTH the stdhello scan and the new kernel scan. The Python scanner (`user/stdpal/scan_isa.py`) was updated to match this policy.

### Key Policy (fail-closed cfg gate)

`tzcnt`/`lzcnt` (the disassembler names for the x86-64-v1-legal `rep bsf`/`rep bsr` encodings, `F3 0F BC`/`F3 0F BD`) are accepted **only** when the mandatory cfg gate proves the toolchain enabled no post-v1 features. Without that proof, they are plain `FORBIDDEN_OTHER` entries.

### Files Changed

| File | Change |
|------|--------|
| `xtask/src/build.rs` | Wired `stdhello_test::kernel_isa_scan(root)` after `build_kernel(root)` in `check()` |
| `user/stdpal/scan_isa.py` | Updated `forbidden_category()` to accept `aliases_allowed` parameter matching Rust |
| `user/stdpal/scan_isa.py` | Added `is_opmask()` function to match Rust's AVX-512 opmask detection |
| `user/stdpal/scan_isa.py` | Fixed `mnemonic_candidates()` to use `['l', 'w', 'q', 'b']` suffix order |
| `user/stdpal/tests/test_scan_isa.py` | Added parity tests for Rust↔Python equivalence |
| `xtask/src/build.rs` | Added test `kernel_isa_scan_is_wired_into_check` |

### Wiring Point

Line 286 in `xtask/src/build.rs`:
```rust
&& check_ring3_builds(root)
&& build_kernel(root)
&& stdhello_test::kernel_isa_scan(root)  // <--- NEW
```

## Negative Controls (red/green pairs)

| Test | Mutation | Expected Red | Restored Green |
|------|----------|--------------|----------------|
| `kernel_isa_scan_is_wired_into_check` | Remove `kernel_isa_scan` call | FAIL | PASS |
| `test_rep_bsf_alias_passes_with_baseline_cfg` | Change `tzcnt` to `tzcntl` | FAIL | PASS |
| `test_forbidden_category_parity_with_rust` | Change `aliases_allowed` flag | FAIL | PASS |

## Gate Exit Codes

- `cargo test -p xtask` → 0 ✓
- `cargo xtask check` → includes kernel ISA scan, builds and checks cross-compiled ELF only
- `python3 -m unittest ...` → 3 tests pass ✓

## Commit

`build(xtask): machine-check the kernel ELF's ISA compliance with one scanner policy` — plus this brief.