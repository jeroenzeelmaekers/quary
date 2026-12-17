#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

SOFT=800 HARD=1500

rust_sources() {
  local roots=() d
  for d in src crates/*/src; do [ -d "$d" ] && roots+=("$d"); done
  [ ${#roots[@]} -gt 0 ] || return 0
  find "${roots[@]}" -type f -name '*.rs' -print0
}

measure() {
  rust_sources | xargs -0 awk '
    function reset() { prod = 0; st = 0; depth = 0 }
    function braces(s,   t, o, c) {
      gsub(/\\./, "", s); gsub(/"[^"]*"/, "", s); gsub(/\047.\047/, "", s)
      sub(/\/\/.*/, "", s)
      t = s; o = gsub(/\{/, "", t); t = s; c = gsub(/\}/, "", t)
      return o - c
    }
    function flush() { if (name != "") printf "%d %s\n", prod, name }
    FNR == 1 { flush(); reset(); name = FILENAME
      testfile = (FILENAME ~ /(^|\/)tests?\.rs$/ || FILENAME ~ /_tests\.rs$/ || FILENAME ~ /(^|\/)tests\//) }
    testfile { next }
    st == 0 {
      if ($0 ~ /^[ \t]*#\[cfg\(test\)\]/) { st = 1; next }
      prod++; next
    }
    st == 1 {
      if ($0 ~ /^[ \t]*#\[/) next
      d = braces($0)
      if (d > 0 || $0 ~ /\{/) { depth = d; st = (depth > 0) ? 2 : 0 }
      else if ($0 ~ /;[ \t]*$/) st = 0
      next
    }
    { depth += braces($0); if (depth <= 0) st = 0 }
    END { flush() }'
}

annotate() { [ "${GITHUB_ACTIONS:-}" = true ] && echo "::$1 file=$2::$3" || true; }

rows=$(measure | sort -rn)

files=0 warnings=0 errors=0
while read -r lines path; do
  [ -n "$path" ] || continue
  files=$((files + 1))
  if [ "$lines" -gt "$HARD" ]; then
    errors=$((errors + 1))
    printf '%6d  ERROR %s (limit %d)\n' "$lines" "$path" "$HARD"
    annotate error "$path" "$lines non-test lines, limit $HARD; split a module out"
  elif [ "$lines" -gt "$SOFT" ]; then
    warnings=$((warnings + 1))
    printf '%6d  warn  %s (soft limit %d)\n' "$lines" "$path" "$SOFT"
    annotate warning "$path" "$lines non-test lines (soft limit $SOFT)"
  fi
done <<< "$rows"

echo "$files Rust files; over $SOFT: $warnings, over $HARD: $errors"
[ "$errors" -eq 0 ]
