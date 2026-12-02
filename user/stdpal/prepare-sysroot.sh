#!/bin/sh
# Recreate the patched build-std source tree entirely inside target/.
set -eu

TOOLCHAIN=nightly-2026-11-20
EXPECTED_COMMIT=6905905bb7727fd0f9223f5fdc9ad4e62236d5a2
SCRIPT_DIR=$(CDPATH= cd -P "$(dirname "$0")" && pwd)
PATCH="$SCRIPT_DIR/patches/0001-std-alloc-reemplazo-s0.patch"
WORK="$SCRIPT_DIR/target/stdpal/rust-src"

SYSROOT=$(rustc "+$TOOLCHAIN" --print sysroot)
if ! rustc "+$TOOLCHAIN" -Vv | grep -F "commit-hash: $EXPECTED_COMMIT" >/dev/null; then
    echo "error: $TOOLCHAIN is not at expected rustc commit $EXPECTED_COMMIT" >&2
    exit 1
fi

SOURCE_LIBRARY="$SYSROOT/lib/rustlib/src/rust/library"
if [ ! -f "$SOURCE_LIBRARY/Cargo.toml" ] || [ ! -f "$SOURCE_LIBRARY/Cargo.lock" ]; then
    echo "error: pinned rust-src library tree is incomplete: $SOURCE_LIBRARY" >&2
    exit 1
fi
if [ ! -f "$PATCH" ]; then
    echo "error: tracked patch is missing: $PATCH" >&2
    exit 1
fi

# WORK is a fixed descendant of this workspace's gitignored target directory.
case "$WORK" in
    "$SCRIPT_DIR"/target/stdpal/rust-src) ;;
    *)
        echo "error: refusing to replace unexpected path: $WORK" >&2
        exit 1
        ;;
esac
rm -rf "$WORK"
mkdir -p "$WORK"
cp -R "$SOURCE_LIBRARY" "$WORK/library"

# git apply skips paths when invoked from this nested, ignored directory.
# Run at the repository root and make the destination explicit instead.
REPO_ROOT=$(git -C "$SCRIPT_DIR" rev-parse --show-toplevel)
case "$WORK" in
    "$REPO_ROOT"/*) WORK_REL=${WORK#"$REPO_ROOT"/} ;;
    *)
        echo "error: patched source destination is outside the repository" >&2
        exit 1
        ;;
esac
cd "$REPO_ROOT"

# A context or pin mismatch stops here, before any patch is applied.
if ! git apply --directory="$WORK_REL" --check "$PATCH"; then
    echo "error: patch does not apply to pristine $TOOLCHAIN rust-src" >&2
    exit 1
fi
git apply --directory="$WORK_REL" "$PATCH"

# Detect double application: forward application must now fail, while reverse
# application must recognize exactly the patched state.
if git apply --directory="$WORK_REL" --check "$PATCH" >/dev/null 2>&1; then
    echo "error: patch remained applicable after being applied" >&2
    exit 1
fi
if ! git apply --directory="$WORK_REL" --reverse --check "$PATCH"; then
    echo "error: patched tree failed the reverse-application identity check" >&2
    exit 1
fi

printf '%s\n' "$WORK/library"
