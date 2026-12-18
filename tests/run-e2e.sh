#!/usr/bin/env bash
# End-to-end test against the mock AI Studio page, with Firefox headless.
# Usage: tests/run-e2e.sh        (extra nix flags via NIX_FLAGS, e.g. --offline)
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
cleanup() {
  kill $(jobs -p) 2>/dev/null || true
  # Everything started for this run (Firefox outlives web-ext): pkill, or /proc where there's none.
  if command -v pkill >/dev/null; then pkill -f "$work" 2>/dev/null || true
  else for p in /proc/[0-9]*; do [ "${p#/proc/}" = "$$" ] && continue
    grep -qa -- "$work/profile" "$p/cmdline" 2>/dev/null && kill "${p#/proc/}" 2>/dev/null; done; fi
  echo "logs: $work"
}
trap cleanup EXIT
port=${E2E_PORT:-8787}   # the server's port; another one keeps clear of a server you already run
for port in $port 9100; do
  if (exec 3<>/dev/tcp/127.0.0.1/$port) 2>/dev/null; then echo "port $port is already in use (E2E_PORT picks another for the server)" >&2; exit 1; fi
done
port=${E2E_PORT:-8787}

# The extension, pointed at the mock page instead of aistudio.google.com.
mkdir -p "$work/run"
cp -r "$repo/plugin" "$work/run/plugin"
sed -i 's#https://aistudio.google.com/\*#http://localhost/*#g' "$work/run/plugin/manifest.json"
# ... and Colab at the mock's other name (serve.py answers as Colab on 127.0.0.1).
sed -i 's#https://colab.research.google.com/\*#http://127.0.0.1/*#g' "$work/run/plugin/manifest.json"
sed -i "s#ws://127.0.0.1:8787/ws/bridge#ws://127.0.0.1:$port/ws/bridge#" "$work/run/plugin/background.js"

server_bin=$(nix build ${NIX_FLAGS:-} "$repo#server" --no-link --print-out-paths)/bin/as-plugin-server
plugin_bin=$(nix build ${NIX_FLAGS:-} "$repo#plugin" --no-link --print-out-paths)/bin/as-plugin-firefox

(cd "$work/run" && MOZ_HEADLESS=1 AS_PLUGIN_PROFILE="$work/profile" "$plugin_bin" --no-input >"$work/firefox.log" 2>&1) &

# e2e.py starts the mock page itself, so it can take it away (a lost connection), and
# finds Firefox by its profile to freeze it (a laptop's sleep).
MOCK_CMD="python3 '$repo/tests/mock-aistudio/serve.py' 9100" FIREFOX_PROFILE="$work/profile" \
ONLY="${ONLY:-}" E2E_BASE="http://127.0.0.1:$port" \
SERVER_CMD="cd '$repo' && PORT=$port AS_PLUGIN_COLAB_URL=http://127.0.0.1:9100 AS_PLUGIN_DATA='$work/data' AS_PLUGIN_TOOLS='$work/tools' '$server_bin'" \
TOOLS_DIR="$work/tools" SERVER_LOG="$work/server.log" python3 -u "$repo/tests/e2e.py"
