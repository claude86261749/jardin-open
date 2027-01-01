# jardin-agy-sandbox: an agy code session's sandbox (bubblewrap), started by the server in a
# terminal of its own. Built by the Nix flake, which fills in the @...@ store paths.
#
# Only what the server mounts is writable: a project session's project folder (its working
# folder, AGY_CWD) with the session's own clones mounted inside it (mounts.tsv), or a session
# from before projects (and the sign-in terminal) its workspace. There is no network: the only
# way out is the session's guard (AGY_GUARD_SOCK), whose CA (AGY_GUARD_CA) is the only one
# trusted, and which refuses this computer and the local network. The one exception, declared on
# the session: with JARDIN_NIX_DAEMON=1 the agent may ask this computer's nix-daemon to build or
# fetch packages, and the daemon downloads outside the guard.
#
# agy is exactly the binary whose sha256 the server checked against the guard's verified builds
# (JARDIN_AGY_BIN).
# Sandbox processes are always killed first when memory runs out, never the server or browser.
printf '%s\n' "${JARDIN_OOM_SCORE_ADJ:-1000}" > /proc/self/oom_score_adj 2>/dev/null || true
if [ -n "${JARDIN_SANDBOX_CGROUP:-}" ] && [ -w "$JARDIN_SANDBOX_CGROUP/cgroup.procs" ]; then
  printf '%s\n' "$$" > "$JARDIN_SANDBOX_CGROUP/cgroup.procs" 2>/dev/null || true
fi
: "${AGY_SESSION:?the session folder}" "${AGY_SESSION_ID:?}" "${AGY_GUARD_SOCK:?}" "${AGY_GUARD_CA:?}" "${JARDIN_AGY_BIN:?the verified agy}"
ws="$AGY_SESSION/workspace"; st="$AGY_SESSION/state"; home=/home/agy
cwd="${AGY_CWD:-$ws}"
mkdir -p "$st/gemini" "$st/config" "$st/local/share/keyrings"
ca=/etc/ssl/guard-ca.pem
gitcfg=/dev/null
if [ -n "${JARDIN_GITCONFIG:-}" ] && [ -f "$JARDIN_GITCONFIG" ]; then gitcfg=/run/jardin/gitconfig; fi
args=(
  --unshare-all --die-with-parent --clearenv
  --ro-bind /nix/store /nix/store
  --ro-bind-data 3 /etc/passwd --ro-bind-data 4 /etc/group --ro-bind-data 5 /etc/hosts
  --ro-bind-try /etc/nsswitch.conf /etc/nsswitch.conf
  --symlink @bash@/bin/sh /bin/sh --symlink @coreutils@/bin/env /usr/bin/env
  --dev /dev --proc /proc
  --tmpfs /home --dir "$home"
  --bind "$st/gemini" "$home/.gemini" --bind "$st/config" "$home/.config" --bind "$st/local" "$home/.local"
  --ro-bind "$AGY_GUARD_SOCK" /run/guard.sock --ro-bind "$AGY_GUARD_CA" "$ca"
)
# /tmp: the session's own host folder while it runs (the server puts dropped files there), else
# a tmpfs as before (the sign-in terminal and tests that start the launcher directly).
if [ -n "${JARDIN_TMP_DIR:-}" ] && [ -d "$JARDIN_TMP_DIR" ]; then
  mkdir -p "$JARDIN_TMP_DIR/runtime"
  args+=(--bind "$JARDIN_TMP_DIR" /tmp)
else
  args+=(--tmpfs /tmp --perms 0700 --dir /tmp/runtime)
fi
# A machine's GPU queue, when it offers one (JARDIN_GPUQ, the gpuq command; nixbox): its socket and its command,
# so that the agent can queue GPU jobs (`gpuq run -- COMMAND`). The queue knows the caller by Jardin's unit, and runs
# each job in a sandbox of its own, with the GPU, the project folder it was started from, and no network.
gpu_path=""
if [ -n "${JARDIN_GPUQ:-}" ] && [ -x "$JARDIN_GPUQ" ] && [ -d /run/gpuq ]; then
  args+=(--ro-bind /run/gpuq /run/gpuq)
  gpu_path="$(dirname "$JARDIN_GPUQ"):"
fi
if [ "${JARDIN_NIX_DAEMON:-0}" = 1 ]; then
  args+=(--ro-bind-try /nix/var/nix/daemon-socket /nix/var/nix/daemon-socket
         --ro-bind-try /etc/nix /etc/nix --ro-bind-try /etc/static /etc/static
         --setenv NIX_REMOTE daemon)
fi
# A project session: the server lists the mounts, in order (ro|rw, the folder, where): the
# project folder, then in it the session's own clones, its GEMINI.md. It also gets its own
# Jardin socket (JARDIN_SOCK: the GitHub routes only, for `git push` and `pr`) and git's global
# configuration (JARDIN_GITCONFIG: credential.helper = jardin), so no GitHub token is in here.
if [ -f "$AGY_SESSION/mounts.tsv" ]; then
  while IFS=$'\t' read -r mode src dest; do
    [ -n "$dest" ] || continue
    if [ "$mode" = rw ]; then args+=(--bind "$src" "$dest"); else args+=(--ro-bind "$src" "$dest"); fi
  done < "$AGY_SESSION/mounts.tsv"
else
  args+=(--bind "$ws" "$ws")
fi
if [ -n "${JARDIN_SOCK:-}" ] && [ -S "$JARDIN_SOCK" ]; then
  args+=(--ro-bind "$JARDIN_SOCK" /run/jardin/jardin.sock --setenv JARDIN_SOCK /run/jardin/jardin.sock)
  if [ -n "${JARDIN_AGY_MCP:-}" ] && [ -f "$JARDIN_AGY_MCP" ]; then
    args+=(--ro-bind "$JARDIN_AGY_MCP" /run/jardin/agy_jardin_mcp.py)
  fi
  if [ -n "${JARDIN_GOOGLE:-}" ]; then
    args+=(
      --setenv JARDIN_GOOGLE "$JARDIN_GOOGLE"
      --setenv JARDIN_GOOGLE_DRIVE_ACCESS "${JARDIN_GOOGLE_DRIVE_ACCESS:-}"
    )
  fi
fi
if [ "$gitcfg" = /run/jardin/gitconfig ]; then
  args+=(--ro-bind "$JARDIN_GITCONFIG" /run/jardin/gitconfig)
fi
args+=(--chdir "$cwd")
if [ -n "${AGY_COLAB_CREDS:-}" ] && [ -f "$AGY_COLAB_CREDS" ]; then
  mkdir -p "$st/config/gcloud"; touch "$st/config/gcloud/application_default_credentials.json"
  adc="$home/.config/gcloud/application_default_credentials.json"
  args+=(--ro-bind "$AGY_COLAB_CREDS" "$adc" --setenv GOOGLE_APPLICATION_CREDENTIALS "$adc")
fi
proxy=http://127.0.0.1:3128
args+=(
  --setenv HOME "$home" --setenv USER agy --setenv LOGNAME agy
  --setenv PATH "${gpu_path}@agyPath@"
  --setenv SHELL @bash@/bin/bash --setenv TERM "${TERM:-xterm-256color}"
  --setenv COLORTERM truecolor --setenv LANG C.UTF-8 --setenv XDG_RUNTIME_DIR /tmp/runtime
  --setenv BROWSER xdg-open --setenv AGY_STATE "$st" --setenv AGY_WORKSPACE "$cwd" --setenv AGY_SESSION_ID "$AGY_SESSION_ID"
  --setenv JARDIN_AGY_BIN "$JARDIN_AGY_BIN"
  --setenv HTTPS_PROXY "$proxy" --setenv HTTP_PROXY "$proxy" --setenv https_proxy "$proxy" --setenv http_proxy "$proxy"
  --setenv NO_PROXY "localhost,127.0.0.1,::1" --setenv no_proxy "localhost,127.0.0.1,::1"
  --setenv SSL_CERT_FILE "$ca" --setenv NIX_SSL_CERT_FILE "$ca" --setenv CURL_CA_BUNDLE "$ca"
  --setenv REQUESTS_CA_BUNDLE "$ca" --setenv PIP_CERT "$ca" --setenv NODE_EXTRA_CA_CERTS "$ca" --setenv GIT_SSL_CAINFO "$ca"
  --setenv GIT_CONFIG_GLOBAL "$gitcfg" --setenv NIX_PATH "nixpkgs=@nixpkgs@"
)
exec bwrap "${args[@]}" -- \
  @dbus@/bin/dbus-run-session --config-file=@dbus@/share/dbus-1/session.conf \
    --dbus-daemon=@dbus@/bin/dbus-daemon -- @agySession@/bin/jardin-agy-session "$@" \
  3< <(echo "agy:x:$(id -u):$(id -g)::$home:/bin/sh") 4< <(echo "agy:x:$(id -g):") \
  5< <(printf '127.0.0.1 localhost\n::1 localhost\n')
