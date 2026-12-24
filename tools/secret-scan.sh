#!/bin/sh
# Refuse a commit that would add a secret. Run it in the repository to commit
# (this one or a sibling), with the exact paths of the commit:
#   tools/secret-scan.sh <path>...
# It looks at the lines each path adds over HEAD, and at the whole of a new
# file. It prints where the match is, never the match. Exit: 0 clean, 1 found,
# 2 could not check.
set -u
[ $# -gt 0 ] || { echo "usage: secret-scan.sh <path>..." >&2; exit 2; }

# Private keys; GitHub, Anthropic/OpenAI, AWS, Slack and Google tokens; JWTs; a
# literal bearer token or password; a URL with a password in it.
pattern='-----BEGIN [A-Z ]*PRIVATE KEY'
pattern="$pattern|gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}"
pattern="$pattern|sk-[A-Za-z0-9_-]{24,}|(AKIA|ASIA)[A-Z0-9]{16}"
pattern="$pattern|xox[abeprs]-[A-Za-z0-9-]{10,}|AIza[A-Za-z0-9_-]{35}"
pattern="$pattern|eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}"
pattern="$pattern|[Bb]earer +[A-Za-z0-9._~+/-]{20,}"
pattern="$pattern|([Pp]assword|[Pp]asswd|[Ss]ecret|[Tt]oken|[Aa]pi_?[Kk]ey)[\"']? *[:=] *[\"'][^\"' ]{12,}[\"']"
pattern="$pattern|https?://[^/ :@]+:[^/ @]+@"

found=0
root=$(git rev-parse --show-toplevel) || exit 2
list=$(mktemp) || exit 2
trap 'rm -f "$list"' EXIT
{ git diff --name-only -z --diff-filter=d HEAD -- "$@" &&
  git ls-files -z --others --exclude-standard --full-name -- "$@"; } > "$list" || exit 2
[ -s "$list" ] || { echo "secret-scan: nothing to check in those paths" >&2; exit 2; }

while IFS= read -r file; do
    if git -C "$root" cat-file -e "HEAD:$file" 2>/dev/null; then
        lines=$(git -C "$root" diff --text --unified=0 HEAD -- "$file" |
            awk '/^@@/ { split($3, a, ","); n = substr(a[1], 2); body = 1; next }
                 body && /^\+/ { print n ":" substr($0, 2); n++ }')
    else
        lines=$(LC_ALL=C grep -a -n '' "$root/$file")
    fi
    hits=$(printf '%s\n' "$lines" | LC_ALL=C grep -a -E -e "$pattern" | cut -d: -f1 | tr '\n' ' ')
    if [ -n "$hits" ]; then
        echo "secret-scan: $file: possible secret at line(s) $hits" >&2
        found=1
    fi
done <<EOF
$(tr '\0' '\n' < "$list")
EOF
[ "$found" -eq 0 ] && echo "secret-scan: clean ($(tr '\0' '\n' < "$list" | grep -c .) files)"
exit "$found"
