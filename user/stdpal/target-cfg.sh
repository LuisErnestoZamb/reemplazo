#!/bin/sh
# Write the mandatory ISA-scanner cfg using the pinned nightly, never the
# repository root's stable toolchain (which cannot use -Zunstable-options).
set -eu

if [ "$#" -ne 1 ]; then
    echo "usage: $0 <output-file>" >&2
    exit 2
fi

SCRIPT_DIR=$(CDPATH= cd -P "$(dirname "$0")" && pwd)
case "$1" in
    /*) OUTPUT=$1 ;;
    *) OUTPUT=$PWD/$1 ;;
esac
TMP="$OUTPUT.tmp.$$"
trap 'rm -f "$TMP"' EXIT HUP INT TERM

cd "$SCRIPT_DIR"
rustc +nightly-2026-11-20 -Zunstable-options --print cfg \
  --target targets/x86_64-reemplazo-user.json \
  -C target-cpu=x86-64 > "$TMP"
mv "$TMP" "$OUTPUT"
trap - EXIT HUP INT TERM
