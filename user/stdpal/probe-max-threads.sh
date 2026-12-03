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

# Every refusal must happen BEFORE anything is removed. Resolve the physical
# destination without creating it: an intermediate symlink must not let
# `rm -rf` reach outside the physical repository. (Review F3-4.)
REPO_ROOT=$(git -C "$SCRIPT_DIR" rev-parse --show-toplevel 2>/dev/null) || {
    echo "error: $SCRIPT_DIR is not inside a git checkout; refusing to build the probe" >&2
    exit 1
}
case "$WORK" in
    "$REPO_ROOT"/*) ;;
    *)
        echo "error: probe destination is outside the repository" >&2
        exit 1
        ;;
esac

REPO_ROOT_REAL=$(CDPATH= cd -P "$REPO_ROOT" && pwd)
WORK_PARENT="$SCRIPT_DIR/target/stdpal"
while [ ! -d "$WORK_PARENT" ]; do
    WORK_PARENT=$(dirname "$WORK_PARENT")
done
WORK_PARENT_REAL=$(CDPATH= cd -P "$WORK_PARENT" && pwd)
case "$WORK_PARENT_REAL" in
    "$REPO_ROOT_REAL"/*) ;;
    *)
        echo "error: refusing to replace a destination outside the physical repository: $WORK_PARENT_REAL" >&2
        exit 1
        ;;
esac

rm -rf "$WORK"
mkdir -p "$WORK/baseline" "$WORK/max-threads" "$WORK/singlethread"

# Insert a field after the target JSON's opening brace. The anchor must not
# be a *key* that could be renamed: if the anchor were a key and that key
# were renamed, the variant would silently become identical to the
# baseline, rustc would accept it, and the probe would report a
# misleading result. The opening brace cannot be renamed without breaking
# the target spec itself. (Review F3-5.)
insert_field() {
    # $1 = source file, $2 = field text, $3 = destination file
    awk -v field="$2" '
        BEGIN { done = 0 }
        { print }
        !done && $0 ~ /^\{/ { print field; done = 1 }
        END { if (!done) exit 3 }
    ' "$1" > "$3"
}

# Always derive the baseline without the field, including after the tracked
# target adopts singlethread=true for the temporary S1 configuration.
awk '!/"singlethread"[[:space:]]*:/' "$TARGET_JSON" > "$WORK/baseline/$TARGET_NAME"
if cmp -s "$WORK/baseline/$TARGET_NAME" "$TARGET_JSON"; then
    echo "error: the tracked target carries no singlethread field to strip" >&2
    exit 1
fi
if ! insert_field "$WORK/baseline/$TARGET_NAME" \
    '  "max-threads": 1,' "$WORK/max-threads/$TARGET_NAME"; then
    echo "error: could not locate the target JSON's opening brace; refusing to build the probe variant" >&2
    exit 1
fi
if ! insert_field "$WORK/baseline/$TARGET_NAME" \
    '  "singlethread": true,' "$WORK/singlethread/$TARGET_NAME"; then
    echo "error: could not locate the target JSON's opening brace; refusing to build the probe variant" >&2
    exit 1
fi

# Each variant must differ from the baseline by exactly one field and by
# nothing else: strip the inserted field again and require byte equality
# with the baseline. This makes "the variant silently became the baseline"
# impossible, whatever the JSON looks like.
strip_field() {
    # $1 = file, $2 = key
    grep -v "\"[ ]*$2\"[ ]*:" "$1"
}
for variant in max-threads singlethread; do
    key=$variant
    if ! strip_field "$WORK/$variant/$TARGET_NAME" "$key" \
        > "$WORK/$variant.stripped"; then
        echo "error: cannot strip the $key field from the probe variant" >&2
        exit 1
    fi
    if ! cmp -s "$WORK/baseline/$TARGET_NAME" "$WORK/$variant.stripped"; then
        echo "error: the $variant probe variant differs from the baseline by more than its own field" >&2
        exit 1
    fi
    if cmp -s "$WORK/baseline/$TARGET_NAME" "$WORK/$variant/$TARGET_NAME"; then
        echo "error: the $variant probe variant is byte-identical to the baseline" >&2
        exit 1
    fi
done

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

# The field's only *cfg* effect must be target_has_threads: every other cfg
# line (the target_has_atomic* family included) has to be identical. The
# probe used to leave this unchecked. (Review F3-2.)
grep -v '^target_has_threads$' "$WORK/baseline.cfg" > "$WORK/baseline.cfg.stripped"
grep -v '^target_has_threads$' "$WORK/singlethread.cfg" > "$WORK/singlethread.cfg.stripped"
if ! cmp -s "$WORK/baseline.cfg.stripped" "$WORK/singlethread.cfg.stripped"; then
    echo "error: singlethread changed the cfg set beyond target_has_threads" >&2
    diff -u "$WORK/baseline.cfg.stripped" "$WORK/singlethread.cfg.stripped" >&2 || true
    exit 1
fi

printf '%s\n' 'baseline: target_has_threads=present'
printf '%s\n' 'max-threads=1: rejected as an unknown target-spec field'
printf '%s\n' 'singlethread=true: target_has_threads=absent'
printf '%s\n' 'RESULT: "singlethread": true controls target_has_threads on nightly-2026-11-20'
printf 'full probe output: %s\n' "$WORK"
