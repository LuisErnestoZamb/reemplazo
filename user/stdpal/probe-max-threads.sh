#!/bin/sh
# Empirically identify the target JSON field controlling target_has_threads.
set -eu

TOOLCHAIN=nightly-2026-11-20
SCRIPT_DIR=$(CDPATH= cd -P "$(dirname "$0")" && pwd)
TARGET_NAME=x86_64-reemplazo-user.json
TARGET_JSON="$SCRIPT_DIR/targets/$TARGET_NAME"
WORK="$SCRIPT_DIR/target/stdpal/max-threads-probe"

case "$WORK" in
    "$SCRIPT_DIR"/target/stdpal/max-threads-probe) ;;
    *)
        echo "error: refusing to replace unexpected path: $WORK" >&2
        exit 1
        ;;
esac
rm -rf "$WORK"
mkdir -p "$WORK/baseline" "$WORK/max-threads" "$WORK/singlethread"
# Always derive the baseline without the field, including after the tracked
# target adopts singlethread=true for the temporary S1 configuration.
awk '!/"singlethread"[[:space:]]*:/' "$TARGET_JSON" > "$WORK/baseline/$TARGET_NAME"
awk '{print} /"max-atomic-width"/ {print "  \"max-threads\": 1,"}' \
    "$WORK/baseline/$TARGET_NAME" > "$WORK/max-threads/$TARGET_NAME"
awk '{print} /"max-atomic-width"/ {print "  \"singlethread\": true,"}' \
    "$WORK/baseline/$TARGET_NAME" > "$WORK/singlethread/$TARGET_NAME"

rustc "+$TOOLCHAIN" -Zunstable-options --print cfg \
    --target "$WORK/baseline/$TARGET_NAME" > "$WORK/baseline.cfg"

# The plan's literal max-threads hypothesis is expected to be rejected. Keep
# its complete stderr as evidence rather than discarding a surprising result.
if rustc "+$TOOLCHAIN" -Zunstable-options --print cfg \
    --target "$WORK/max-threads/$TARGET_NAME" \
    > "$WORK/max-threads.cfg" 2> "$WORK/max-threads.stderr"; then
    echo "error: pinned rustc unexpectedly accepted max-threads; inspect $WORK/max-threads.cfg" >&2
    exit 1
fi
if ! grep -F 'unknown field `max-threads`' "$WORK/max-threads.stderr" >/dev/null; then
    echo "error: max-threads failed for an unexpected reason; inspect $WORK/max-threads.stderr" >&2
    exit 1
fi

rustc "+$TOOLCHAIN" -Zunstable-options --print cfg \
    --target "$WORK/singlethread/$TARGET_NAME" > "$WORK/singlethread.cfg"

if ! grep -Fx 'target_has_threads' "$WORK/baseline.cfg" >/dev/null; then
    echo "error: baseline target unexpectedly lacks target_has_threads" >&2
    exit 1
fi
if grep -Fx 'target_has_threads' "$WORK/singlethread.cfg" >/dev/null; then
    echo "error: singlethread=true did not remove target_has_threads" >&2
    exit 1
fi

printf '%s\n' 'baseline: target_has_threads=present'
printf '%s\n' 'max-threads=1: rejected as an unknown target-spec field'
printf '%s\n' 'singlethread=true: target_has_threads=absent'
printf '%s\n' 'RESULT: "singlethread": true controls target_has_threads on nightly-2026-11-20'
printf 'full probe output: %s\n' "$WORK"
