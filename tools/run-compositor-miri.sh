#!/bin/sh
# Run the B1-F2 compile-fail assertion and the scoped-access Miri model.
set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
TOOLCHAIN=${MIRI_TOOLCHAIN:-nightly-2026-11-20}
TARGET_DIR="$ROOT/target/compositor-miri"
COMPILE_FAIL_DIR="$TARGET_DIR/compile-fail"
COMPILE_FAIL_LOG="$COMPILE_FAIL_DIR/old_two_safe_calls.log"
mkdir -p "$COMPILE_FAIL_DIR"

rustc "+$TOOLCHAIN" \
    --edition=2024 \
    --crate-name old_two_safe_calls \
    "$ROOT/tools/compositor-miri/compile-fail/old_two_safe_calls.rs" \
    --out-dir "$COMPILE_FAIL_DIR" \
    >"$COMPILE_FAIL_LOG" 2>&1
compile_fail_status=$?
cat "$COMPILE_FAIL_LOG"
printf 'old-two-safe-calls compile exit: %s (nonzero required)\n' "$compile_fail_status"
if [ "$compile_fail_status" -eq 0 ]; then
    printf 'error: the old aliasing shape unexpectedly compiled\n' >&2
    exit 1
fi
if ! grep -q 'lifetime may not live long enough' "$COMPILE_FAIL_LOG"; then
    printf 'error: rejection was not the expected closure-lifetime diagnostic\n' >&2
    exit 1
fi

CARGO_TARGET_DIR="$TARGET_DIR" cargo "+$TOOLCHAIN" miri run \
    --manifest-path "$ROOT/tools/compositor-miri/Cargo.toml"
miri_status=$?
printf 'scoped-model Miri exit: %s (zero required)\n' "$miri_status"
exit "$miri_status"
