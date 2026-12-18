#!/usr/bin/env bash
# End-to-end test against the mock AI Studio page, with Firefox headless and the Rust server.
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

# The server's secret, made here so the test knows its keys before the server starts: the
# sign-in key for the harness's requests, and the bridge token the extension pairs with (a
# real Firefox picks that up from the signed-in app page; the test one starts before the server).
mkdir -p "$work/data"
python3 -c 'import secrets; print(secrets.token_hex(32), end="")' > "$work/data/secret"
chmod 600 "$work/data/secret"
derive() { python3 -c 'import hmac, hashlib, sys; print(hmac.new(open(sys.argv[1], "rb").read(), sys.argv[2].encode(), hashlib.sha256).hexdigest())' "$work/data/secret" "$1"; }
key=$(derive login)
bridge=$(derive bridge)

# The extension, pointed at the mock page instead of aistudio.google.com, and paired.
mkdir -p "$work/run"
cp -r "$repo/extension" "$work/run/extension"
sed -i 's#https://aistudio.google.com/\*#http://localhost/*#g' "$work/run/extension/manifest.json"
# ... and Colab at the mock's other name (serve.py answers as Colab on 127.0.0.1).
sed -i 's#https://colab.research.google.com/\*#http://127.0.0.1/*#g' "$work/run/extension/manifest.json"
sed -i "s#ws://127.0.0.1:8787/ws/bridge#ws://127.0.0.1:$port/ws/bridge#" "$work/run/extension/background.js"
sed -i "s#^const PRESET_TOKEN = \"\";#const PRESET_TOKEN = \"$bridge\";#" "$work/run/extension/background.js"
grep -q "PRESET_TOKEN = \"$bridge\"" "$work/run/extension/background.js" || { echo "couldn't pair the test extension (PRESET_TOKEN)" >&2; exit 1; }

server_bin=$(nix build ${NIX_FLAGS:-} "$repo#serve" --no-link --print-out-paths)/bin/jardin-serve
plugin_bin=$(nix build ${NIX_FLAGS:-} "$repo#plugin" --no-link --print-out-paths)/bin/jardin-firefox

(cd "$work/run" && MOZ_HEADLESS=1 JARDIN_PROFILE="$work/profile" JARDIN_DATA="$work/no-data" "$plugin_bin" --no-input >"$work/firefox.log" 2>&1) &

# e2e.py starts the mock page itself, so it can take it away (a lost connection), and
# finds Firefox by its profile to freeze it (a laptop's sleep).
MOCK_CMD="python3 '$repo/tests/mock-aistudio/serve.py' 9100" FIREFOX_PROFILE="$work/profile" \
ONLY="${ONLY:-}" E2E_BASE="http://127.0.0.1:$port" E2E_KEY="$key" \
SERVER_CMD="cd '$repo' && PORT=$port JARDIN_COLAB_URL=http://127.0.0.1:9100 JARDIN_DATA='$work/data' JARDIN_TOOLS='$work/tools' '$server_bin'" \
TOOLS_DIR="$work/tools" SERVER_LOG="$work/server.log" python3 -u "$repo/tests/e2e.py"
