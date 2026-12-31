#!/usr/bin/env bash
# The Leptos interface's size budget: what each route loads of the build (the WebAssembly, the
# JavaScript and the stylesheet), compressed with gzip -9 as the server sends it to a browser that
# takes gzip, against crates/singularr-ui/budget.txt. It prints each file raw and compressed and
# fails when one outgrows its budget, or when a file the budget names is not in the build. The
# Dockerfile's builder stage runs it after cargo leptos; tools/warm.sh leptos does too.
#
#   tools/leptos_budget.sh [PKG_DIR] [HASH_TXT]
#       defaults: target/site/pkg and target/release/hash.txt, where cargo leptos writes them
#
# The budget: one line per route and file, `<route> <js|wasm|css> <bytes, gzip -9>`; `#` starts a
# comment. Every route loads the same three files today (one WebAssembly for the whole interface).
# A budget is set from a measured build, a little above it: a change that grows a file past it
# raises the budget in the same commit, with the reason.
set -euo pipefail
cd "$(dirname "$0")/.."
PKG="${1:-target/site/pkg}"
HASHES="${2:-target/release/hash.txt}"
BUDGET=crates/singularr-ui/budget.txt
NAME=singularr

[ -s "$HASHES" ] || { echo "== LEPTOS_BUDGET no hash.txt at $HASHES" >&2; exit 1; }
fail=0
while read -r route kind limit rest; do
  case "$route" in '' | '#'*) continue ;; esac
  hash="$(sed -n "s/^$kind: *//p" "$HASHES" | head -n 1)"
  file="$PKG/$NAME.$hash.$kind"
  if [ -z "$hash" ] || [ ! -f "$file" ]; then
    echo "== LEPTOS_BUDGET $route $kind: not in the build ($file)"
    fail=1
    continue
  fi
  raw="$(wc -c <"$file" | tr -d ' ')"
  packed="$(gzip -9 -c "$file" | wc -c | tr -d ' ')"
  if [ "$packed" -le "$limit" ]; then verdict=ok; else verdict=OVER; fail=1; fi
  echo "== LEPTOS_BUDGET $route $kind: $raw bytes, $packed gzip -9, budget $limit: $verdict"
done <"$BUDGET"
exit "$fail"
