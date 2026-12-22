# pr: GitHub pull requests in this session's attached repositories (Jardin code session).
#
#   pr open [--repo NAME] [--title TITLE] [--into BRANCH]   (description on standard input)
#   pr status
#   pr merge --repo NAME --number N --asked "the user's words"   (ONLY when the user asks)
#   pr close --repo NAME --number N [--asked "the user's words"]
#
# Each repository is checked out on a branch of this session's own (session/<id>/...), with
# origin on GitHub. Commit, `git push origin HEAD`, then `pr open`: it asks Jardin (over the
# session's own socket) to open a pull request on GitHub from that branch into the branch the
# session started from, or --into, or to update the open one. `pr` itself needs no GitHub token.
# pr status lists all pull requests in the attached repositories. pr merge/close act on any of
# them, only when the user asked for it: --asked is what they said, recorded with the action.
set -euo pipefail
sock="${JARDIN_SOCK:-/run/jardin/jardin.sock}"
ws="${AGY_WORKSPACE:-$PWD}"
sid="${AGY_SESSION_ID:?not in a code session}"

die() { echo "pr: $*" >&2; exit 1; }

call() { # METHOD PATH [JSON]
  local method="$1" path="$2" body="${3:-}" out d
  if [ -n "$body" ]; then
    out="$(curl -sS --fail-with-body --unix-socket "$sock" -X "$method" -H 'Content-Type: application/json' -d "$body" "http://localhost$path" 2>&1)" || {
      d="$(printf '%s' "$out" | jq -r '.detail // empty' 2>/dev/null || true)"
      die "${d:-$out}"
    }
  else
    out="$(curl -sS --fail-with-body --unix-socket "$sock" -X "$method" "http://localhost$path" 2>&1)" || {
      d="$(printf '%s' "$out" | jq -r '.detail // empty' 2>/dev/null || true)"
      die "${d:-$out}"
    }
  fi
  printf '%s' "$out"
}

cmd="${1:-}"; shift || true
case "$cmd" in
  status)
    resp="$(call GET /github/prs)"
    [ "$(printf '%s' "$resp" | jq 'length')" != 0 ] || { echo "No pull requests yet."; exit 0; }
    printf '%s' "$resp" | jq -r '.[] | "#\(.number) \(.repo): \(.title) [\(.state)] \(.source) -> \(.target)  \(.url)"'
    exit 0 ;;
  open) ;;
  merge)
    repo="" number="" asked=""
    while [ $# -gt 0 ]; do
      case "$1" in
        --repo) repo="$2"; shift 2 ;;
        --number) number="${2#\#}"; shift 2 ;;
        --asked) asked="$2"; shift 2 ;;
        *) die "unknown argument $1" ;;
      esac
    done
    [ -n "$repo" ] || die "give --repo NAME"
    case "$number" in ''|*[!0-9]*) die "give --number N (pr status shows them)" ;; esac
    [ -n "$asked" ] || die "give --asked with what the user said asking you to merge: merge only when the user asks"
    body="$(jq -n --arg repo "$repo" --argjson number "$number" --arg asked "$asked" \
      '{repo:$repo, number:$number, asked:$asked}')"
    resp="$(call POST /github/merge "$body")"
    echo "pr: merged #$number of $repo (into $(printf '%s' "$resp" | jq -r '.target // "?"'))."
    exit 0 ;;
  close)
    repo="" number="" asked=""
    while [ $# -gt 0 ]; do
      case "$1" in
        --repo) repo="$2"; shift 2 ;;
        --number) number="${2#\#}"; shift 2 ;;
        --asked) asked="$2"; shift 2 ;;
        *) die "unknown argument $1" ;;
      esac
    done
    [ -n "$repo" ] || die "give --repo NAME"
    case "$number" in ''|*[!0-9]*) die "give --number N (pr status shows them)" ;; esac
    body="$(jq -n --arg repo "$repo" --argjson number "$number" --arg asked "$asked" \
      '{repo:$repo, number:$number} + (if $asked == "" then {} else {asked:$asked} end)')"
    resp="$(call POST /github/close "$body")"
    echo "pr: closed #$number of $repo."
    exit 0 ;;
  *) awk '/^# /{on=1} on&&!/^#/{exit} on' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac

repo="" title="" into=""
while [ $# -gt 0 ]; do
  case "$1" in
    --repo) repo="$2"; shift 2 ;;
    --title) title="$2"; shift 2 ;;
    --into) into="$2"; shift 2 ;;
    *) die "unknown argument $1" ;;
  esac
done
if [ -z "$repo" ]; then
  top="$(git rev-parse --show-toplevel 2>/dev/null)" || die "not in a repository: give --repo NAME"
  [ "$(dirname "$top")" = "$ws" ] || die "not in one of the session's repositories: give --repo NAME"
  repo="$(basename "$top")"
fi
dir="$ws/$repo"
[ -d "$dir/.git" ] || die "no repository $repo in this session"
branch="$(git -C "$dir" symbolic-ref --short HEAD)" || die "$repo isn't on a branch"
case "$branch" in session/"$sid"/*) ;; *) die "$repo is on $branch; work on a session/$sid/... branch" ;; esac
if [ -n "$(git -C "$dir" status --porcelain --untracked-files=no)" ]; then
  die "$repo has uncommitted changes: commit them first"
fi
[ -n "$title" ] || title="$(git -C "$dir" log -1 --format=%s)"
body=""
[ -t 0 ] || body="$(cat)"
json="$(jq -n --arg repo "$repo" --arg branch "$branch" --arg title "$title" --arg body "$body" --arg into "$into" \
  '{repo:$repo, branch:$branch, title:$title, body:$body, into:$into}')"
resp="$(call POST /github/pr "$json")"
printf 'pr: #%s %s (%s -> %s): %s\n' \
  "$(printf '%s' "$resp" | jq -r '.number')" "$repo" \
  "$(printf '%s' "$resp" | jq -r '.source')" "$(printf '%s' "$resp" | jq -r '.target')" \
  "$(printf '%s' "$resp" | jq -r '.url')"
