# pr: hand your work back as a pull request (AI Studio Local code session).
#
#   pr open [--repo NAME] [--title TITLE] [--into BRANCH]   (description on standard input)
#   pr status
#   pr merge --repo NAME --number N --asked "the user's words"   (ONLY when the user asks)
#
# The branch checked out in the repository (session/<id>/...) is handed back as it is
# committed: commit first. The server takes it into its own copy of the repository and opens
# (or updates) a pull request into the branch the session started from, or --into.
# pr merge merges one of this session's pull requests, only when the user asked for it:
# --asked is what they said, kept with the merge and shown to them.
set -euo pipefail
ws="${AGY_WORKSPACE:?not in a code session}"   # the working folder: the repositories are in it
sid="${AGY_SESSION_ID:?not in a code session}"
out="${AGY_PR_DIR:-$ws/.pr}"                     # the session's own, outside a project's shared folder
mkdir -p "$out/requests" "$out/bundles"

die() { echo "pr: $*" >&2; exit 1; }

cmd="${1:-}"; shift || true
case "$cmd" in
  status)
    if [ -f "$out/status.json" ]; then jq -r '.[] | "#\(.number) \(.repo): \(.title) [\(.state)] \(.source) -> \(.target)\(if .error then "  error: \(.error)" else "" end)"' "$out/status.json"
    else echo "No pull requests yet."; fi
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
    n="$(date +%s%N)"
    jq -n --arg repo "$repo" --argjson number "$number" --arg asked "$asked" \
      '{action:"merge", repo:$repo, number:$number, asked:$asked}' > "$out/requests/$n.json.tmp"
    mv "$out/requests/$n.json.tmp" "$out/requests/$n.json"
    for _ in $(seq 1 20); do
      sleep 0.5
      [ -e "$out/requests/$n.json" ] || break
    done
    st="$(jq -r --arg r "$repo" --argjson n "$number" '[.[] | select(.repo == $r and .number == $n)][0].state // empty' "$out/status.json" 2>/dev/null || true)"
    err="$(jq -r --arg r "$repo" '[.[] | select(.repo == $r and .state == "error")][-1].error // empty' "$out/status.json" 2>/dev/null || true)"
    if [ "$st" = merged ]; then echo "pr: merged #$number of $repo."
    elif [ -n "$err" ]; then die "not merged: $err"
    else echo "pr: asked to merge #$number of $repo (pr status shows whether it was)."; fi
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
base="$(jq -r --arg r "$repo" '.[$r].base // empty' "$out/repos.json" 2>/dev/null || true)"
[ -n "$title" ] || title="$(git -C "$dir" log -1 --format=%s)"
body=""
[ -t 0 ] || body="$(cat)"
n="$(date +%s%N)"
bundle="$out/bundles/$n-$repo.bundle"
if [ -n "$base" ] && git -C "$dir" cat-file -e "$base^{commit}" 2>/dev/null && [ "$(git -C "$dir" rev-list --count "$base..$branch")" -gt 0 ]; then
  git -C "$dir" bundle create -q "$bundle" "$branch" "^$base"
else
  [ "$(git -C "$dir" rev-list --count "${base:+$base..}$branch")" -gt 0 ] || die "$branch has no commits of its own yet"
  git -C "$dir" bundle create -q "$bundle" "$branch"
fi
jq -n --arg repo "$repo" --arg branch "$branch" --arg title "$title" --arg body "$body" --arg into "$into" \
  --arg bundle "$(basename "$bundle")" '{repo:$repo, branch:$branch, title:$title, body:$body, into:$into, bundle:$bundle}' \
  > "$out/requests/$n.json.tmp"
mv "$out/requests/$n.json.tmp" "$out/requests/$n.json"
echo "pr: handed $branch of $repo back; the pull request appears in AI Studio Local in a moment (pr status)."
