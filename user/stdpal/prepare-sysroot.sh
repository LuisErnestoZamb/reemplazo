#!/bin/sh
# Recreate the patched build-std source tree entirely inside target/.
set -eu

# Make the patch glob's lexical order independent of the caller's locale.
LC_ALL=C
export LC_ALL

TOOLCHAIN=nightly-2026-11-20
EXPECTED_COMMIT=6905905bb7727fd0f9223f5fdc9ad4e62236d5a2
# The source-selection contract is a *cargo* implementation detail
# (`src/compiler/standard_lib.rs::detect_sysroot_src_path` at cargo commit
# f93c676e), not a rustc one: a different cargo can select a different
# source tree while the rustc commit still matches. Pin both.
EXPECTED_CARGO_COMMIT=f93c676e3e7ab1aee08dc95d869700f6b99a1a20
SCRIPT_DIR=$(CDPATH= cd -P "$(dirname "$0")" && pwd)
WORK="$SCRIPT_DIR/target/stdpal/rust-src"

SYSROOT=$(rustc "+$TOOLCHAIN" --print sysroot)
if ! rustc "+$TOOLCHAIN" -Vv | grep -F "commit-hash: $EXPECTED_COMMIT" >/dev/null; then
    echo "error: $TOOLCHAIN is not at expected rustc commit $EXPECTED_COMMIT" >&2
    exit 1
fi
if ! cargo "+$TOOLCHAIN" -Vv | grep -F "commit-hash: $EXPECTED_CARGO_COMMIT" >/dev/null; then
    echo "error: $TOOLCHAIN is not at expected cargo commit $EXPECTED_CARGO_COMMIT" >&2
    exit 1
fi

SOURCE_LIBRARY="$SYSROOT/lib/rustlib/src/rust/library"
if [ ! -f "$SOURCE_LIBRARY/Cargo.toml" ] || [ ! -f "$SOURCE_LIBRARY/Cargo.lock" ]; then
    echo "error: pinned rust-src library tree is incomplete: $SOURCE_LIBRARY" >&2
    exit 1
fi
# Expand and validate the complete sorted patch series before removing an old
# generated tree. An unmatched glob remains a literal path and fails this check.
set -- "$SCRIPT_DIR"/patches/*.patch
if [ ! -f "$1" ]; then
    echo "error: no tracked patches found in $SCRIPT_DIR/patches" >&2
    exit 1
fi
for PATCH in "$@"; do
    if [ ! -f "$PATCH" ]; then
        echo "error: tracked patch is not a regular file: $PATCH" >&2
        exit 1
    fi
done

# WORK is a fixed descendant of this workspace's gitignored target directory.
case "$WORK" in
    "$SCRIPT_DIR"/target/stdpal/rust-src) ;;
    *)
        echo "error: refusing to replace unexpected path: $WORK" >&2
        exit 1
        ;;
esac

# Every refusal must happen BEFORE anything is removed: a failure here must
# never destroy a pre-existing tree. (Review F3-1: the tree used to be
# `rm -rf`'d first, so running this outside a git checkout deleted a
# pre-seeded directory and then failed.)
REPO_ROOT=$(git -C "$SCRIPT_DIR" rev-parse --show-toplevel 2>/dev/null) || {
    echo "error: $SCRIPT_DIR is not inside a git checkout; refusing to build the patched tree" >&2
    exit 1
}
case "$WORK" in
    "$REPO_ROOT"/*) WORK_REL=${WORK#"$REPO_ROOT"/} ;;
    *)
        echo "error: patched source destination is outside the repository" >&2
        exit 1
        ;;
esac

# The physical destination must stay inside the physical repository: an
# intermediate symlink (`target` pointing elsewhere) would otherwise make
# `rm -rf` reach outside the workspace. A final-component symlink is only
# unlinked, so checking the parent (or nearest existing ancestor) is enough.
# Resolve without creating anything; only mkdir after the guard. (Review F3-4.)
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

mkdir -p "$SCRIPT_DIR/target/stdpal"
rm -rf "$WORK"
mkdir -p "$WORK"
cp -R "$SOURCE_LIBRARY" "$WORK/library"

# A failure after the copy must not leave a half-built tree behind.
fail_after_copy() {
    echo "error: $1" >&2
    rm -rf "$WORK"
    exit 1
}

# git apply skips paths when invoked from this nested, ignored directory.
# Run at the repository root and make the destination explicit instead.
cd "$REPO_ROOT"

# Apply each patch in C-locale lexical order with its own pristine-context
# check and post-application identity pair. A later failure removes the whole
# generated tree rather than leaving a partially applied series behind.
for PATCH in "$@"; do
    # A context or pin mismatch stops here, before this patch is applied.
    if ! git apply --directory="$WORK_REL" --check "$PATCH"; then
        fail_after_copy "patch does not apply to pristine $TOOLCHAIN rust-src: $PATCH"
    fi
    if ! git apply --directory="$WORK_REL" "$PATCH"; then
        fail_after_copy "patch application failed: $PATCH"
    fi

    # Detect double application: forward application must now fail, while
    # reverse application must recognize exactly this patch's applied state.
    if git apply --directory="$WORK_REL" --check "$PATCH" >/dev/null 2>&1; then
        fail_after_copy "patch remained applicable after being applied: $PATCH"
    fi
    if ! git apply --directory="$WORK_REL" --reverse --check "$PATCH"; then
        fail_after_copy "patched tree failed the reverse-application identity check: $PATCH"
    fi
done

printf '%s\n' "$WORK/library"
