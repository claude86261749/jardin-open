# git-credential-jardin: git's credential helper inside a Jardin session's sandbox.
#
# It asks the session's own Jardin socket for the push credential of this session's GitHub
# repositories. The token lives in this process for one request; nothing is written to a file or
# put in the environment. For any other host, or without a connection, it says nothing and git
# carries on (and fails to authenticate, as it should).
set -euo pipefail
[ "${1:-get}" = get ] || exit 0
proto="" host="" path=""
while IFS= read -r line; do
  [ -n "$line" ] || break
  case "$line" in
    protocol=*) proto="${line#*=}" ;;
    host=*) host="${line#*=}" ;;
    path=*) path="${line#*=}" ;;
  esac
done
[ "$proto" = https ] || exit 0
[ "$host" = github.com ] || exit 0
sock="${JARDIN_SOCK:-/run/jardin/jardin.sock}"
body="$(jq -cn --arg h "$host" --arg p "$path" '{host:$h, path:$p}')"
resp="$(curl -sS --unix-socket "$sock" -H 'Content-Type: application/json' -d "$body" http://localhost/github/credential 2>/dev/null)" || exit 0
user="$(printf '%s' "$resp" | jq -r '.username // empty' 2>/dev/null || true)"
pass="$(printf '%s' "$resp" | jq -r '.password // empty' 2>/dev/null || true)"
[ -n "$pass" ] || exit 0
printf 'username=%s\npassword=%s\n' "$user" "$pass"
