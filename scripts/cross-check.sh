#!/usr/bin/env bash
# Build the test suites for the static Linux and Windows targets and run them:
# Linux musl natively, Windows under Wine. Runs on the boatparty sandbox
# (Linux x86_64): boatparty run cross
set -euo pipefail
cd "$(dirname "$0")/.."
(cd liveboard && bun install --frozen-lockfile >/dev/null && bun run build >/dev/null)

test_binaries() {
  cargo zigbuild --release --tests --target "$1" --message-format=json 2>/dev/null \
    | python3 -c 'import json,sys
for line in sys.stdin:
    try: m = json.loads(line)
    except ValueError: continue
    if m.get("reason") == "compiler-artifact" and m.get("profile", {}).get("test") and m.get("executable"):
        print(m["executable"])'
}

run_suite() {
  local target="$1" runner="$2" failed=0 total=0
  echo "==> building tests for $target"
  cargo zigbuild --release --tests --target "$target" 2>&1 | grep -E "^(warning|error)" -A5 || true
  mapfile -t binaries < <(test_binaries "$target")
  [ "${#binaries[@]}" -gt 0 ] || { echo "no test binaries for $target" >&2; return 1; }
  for bin in "${binaries[@]}"; do
    name=$(basename "$bin")
    if out=$($runner "$bin" 2>&1); then status=0; else status=$?; fi
    summary=$(printf '%s\n' "$out" | grep -E "^test result" | tail -1)
    echo "$target $name: ${summary:-no summary (exit $status)}"
    passed=$(printf '%s' "$summary" | sed -n 's/.* \([0-9]*\) passed.*/\1/p')
    total=$((total + ${passed:-0}))
    if [ "$status" -ne 0 ]; then
      failed=1
      printf '%s\n' "$out" | grep -E "panicked|FAILED|failures:" -A8 | head -60
    fi
  done
  echo "==> $target: $total tests passed$( [ "$failed" -eq 0 ] || echo ', SOME FAILED')"
  return "$failed"
}

status=0
run_suite x86_64-unknown-linux-musl "" || status=1
export WINEDEBUG=-all WINEPREFIX="${WINEPREFIX:-$HOME/.wine-clodex}"
wineboot -i >/dev/null 2>&1 || true
run_suite x86_64-pc-windows-gnu wine || status=1
exit "$status"
