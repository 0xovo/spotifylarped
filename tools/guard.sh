#!/bin/sh
# Guard: stop personal/internal files and personal names from being
# committed or pushed. Loud stop, human decides. No silent stripping.
# Usage: tools/guard.sh [staged|push]   (default: staged)
set -u
mode="${1:-staged}"
root="$(git rev-parse --show-toplevel)"
list="$root/tools/blocked-files.txt"
fail=0

case "$mode" in
  staged) files="$(git diff --cached --name-only --diff-filter=ACM)" ;;
  push)
    upstream="$(git rev-parse --abbrev-ref --symbolic-full-name @{u} 2>/dev/null || echo origin/master)"
    files="$(git diff --name-only --diff-filter=ACM "$upstream"...HEAD 2>/dev/null || git ls-files)"
    ;;
  *) echo "guard: unknown mode $mode" >&2; exit 2 ;;
esac

patterns="$(grep -v -e "^#" -e "^$" "$list")"
for f in $files; do
  for p in $patterns; do
    case "$f" in
      $p) echo "guard: BLOCKED file $f (matches $p in tools/blocked-files.txt)" >&2; fail=1 ;;
    esac
  done
done

# Personal-name grep over the content being committed/pushed.
# Names live in tools/blocked-names.txt if present (kept local, gitignored),
# so the guard itself never carries them into the repo.
names_file="$root/tools/blocked-names.txt"
if [ -f "$names_file" ]; then
  names="$(grep -v -e "^#" -e "^$" "$names_file" | paste -sd "|" -)"
  if [ -n "$names" ]; then
    if [ "$mode" = staged ]; then
      hits="$(git diff --cached -U0 --diff-filter=ACM | grep -i -E "^\+.*($names)" | head -5)"
    else
      hits="$(git grep -i -E "$names" HEAD -- . 2>/dev/null | head -5)"
    fi
    if [ -n "$hits" ]; then
      echo "guard: BLOCKED personal name in $mode content:" >&2
      echo "$hits" >&2
      fail=1
    fi
  fi
fi

if [ "$fail" -ne 0 ]; then
  echo "guard: stopped. Unstage the files above, or edit tools/blocked-files.txt if the list is wrong." >&2
  exit 1
fi
echo "guard: clean ($mode)"
exit 0
