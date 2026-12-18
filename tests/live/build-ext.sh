#!/usr/bin/env bash
# Builds a development copy of the extension for testing against the REAL sites:
#   tests/live/build-ext.sh OUT_DIR [PORT] [READER_JS]
# - points it at a server on PORT (default 8797), so it never talks to your own server on 8787;
# - optionally merges a reader script (READER_JS) into its background page, for screenshots.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
out=$1; port=${2:-8797}; reader=${3:-}
rm -rf "$out"; cp -r "$repo/plugin" "$out"
sed -i "s#ws://127.0.0.1:8787/ws/bridge#ws://127.0.0.1:$port/ws/bridge#" "$out/background.js"
grep -q "127.0.0.1:$port" "$out/background.js"
python3 - "$out/manifest.json" "$reader" <<'PY'
import json, sys, shutil, os
p, reader = sys.argv[1], sys.argv[2]
m = json.load(open(p))
m["name"] += " (live test)"
m["browser_specific_settings"]["gecko"]["id"] = "aistudio-bridge-live@local"
if reader:
    shutil.copy(reader, os.path.join(os.path.dirname(p), "reader.js"))
    m["background"]["scripts"].append("reader.js")
    m["permissions"] = sorted(set(m["permissions"]) | {"<all_urls>", "tabs"})
json.dump(m, open(p, "w"), indent=2)
PY
echo "$out"
