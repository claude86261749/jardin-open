# jardin-pi-sandbox: a pi code session's sandbox (bubblewrap), started by the server in a
# terminal of its own. Built by the Nix flake, which fills in the @...@ store paths.
#
# As agy's, only what the server mounts writable is (mounts.tsv: the project folder, the
# session's clones in it, its AGENTS.md read only), plus pi's own: its account's
# configuration folder (PI_AGENT_DIR, ~/.pi/agent: sign-ins, models, settings, shared by the
# account's sessions), the session's conversations, and the live file the chat view's extension
# (PI_LIVE_EXT, read only) writes, and the image conversion extension (pi_images.ts, read
# only) re-encodes images read by tools as WebP at quality 80 before they go to the model.
#
# pi has no guard (it sends nothing of its own) and reaches the internet, for the provider you
# configure, through a network namespace of its own (pasta): not this computer's network. So it
# can't reach services on this computer (the server, a database, a desktop's X11 or D-Bus
# sockets) except the ports its account lists (JARDIN_PI_PORTS: local model servers), each
# forwarded on its own. With JARDIN_NIX_DAEMON=1 it may also use this computer's nix-daemon,
# which downloads on its own, as declared on the session.
#
# A session has its own socket to the server (JARDIN_SOCK, read only at /run/jardin/jardin.sock),
# answering only for that session: messages with the sessions you connected it to, which pi's
# extension for them (PI_SESSIONS_EXT, read only) adds to the conversation; with Google Drive
# or Colab on (JARDIN_GOOGLE: drive,colab), short-lived access tokens, which pi's Google extension
# (PI_GOOGLE_EXT, read only) asks for (the Google sign-ins stay with the server: nothing here
# holds a refresh token); and the GitHub routes: the push credential for the session's own
# repositories (git's credential helper `jardin`, through JARDIN_GITCONFIG) and `pr`. No GitHub
# token file is mounted; a GitHub-enabled session may obtain the OAuth token. Pi also gets its Exa Lite search extension (PI_EXA_EXT,
# read only); the server passes the Exa API key it keeps (Settings › Code) as EXA_API_KEY when set.
# Sandbox processes are always killed first when memory runs out, never the server or browser.
printf '%s\n' "${JARDIN_OOM_SCORE_ADJ:-1000}" > /proc/self/oom_score_adj 2>/dev/null || true
if [ -n "${JARDIN_SANDBOX_CGROUP:-}" ] && [ -w "$JARDIN_SANDBOX_CGROUP/cgroup.procs" ]; then
  printf '%s\n' "$$" > "$JARDIN_SANDBOX_CGROUP/cgroup.procs" 2>/dev/null || true
fi
: "${PI_SESSION:?the session folder}" "${PI_AGENT_DIR:?the pi folder of the account}" "${PI_LIVE_EXT:?pi_live.ts}"
ws="$PI_SESSION/workspace"; st="$PI_SESSION/state"; home=/home/pi
cwd="${AGY_CWD:-$ws}"
mkdir -p "$st/pi-sessions" "$st/pi-live" "$PI_AGENT_DIR"
# The sandbox's /etc/passwd, group and hosts, as files in the session's state folder (which the
# sandbox can't reach: it only gets pi-sessions and pi-live in it). Not as file descriptors, as
# agy's sandbox takes them: pasta closes every descriptor it inherits before it starts bwrap.
etc="$st/etc"; mkdir -p "$etc"
echo "pi:x:$(id -u):$(id -g)::$home:/bin/sh" > "$etc/passwd"
echo "pi:x:$(id -g):" > "$etc/group"
printf '127.0.0.1 localhost\n::1 localhost\n' > "$etc/hosts"
# With pasta keeping this computer's services out (--no-map-gw), a loopback host resolver
# (systemd-resolved's 127.0.0.53) is unreachable from its namespace. Give the sandbox a
# documentation address and have pasta forward only DNS to the host's nameserver.
dns_opts=()
if [ -e /dev/net/tun ]; then
  host_ns4=$(awk '$1 == "nameserver" && $2 ~ /^[0-9]+(\.[0-9]+){3}$/ { print $2; exit }' /etc/resolv.conf 2>/dev/null || true)
  host_ns6=$(awk '$1 == "nameserver" && $2 ~ /:/ && $2 !~ /%/ { print $2; exit }' /etc/resolv.conf 2>/dev/null || true)
  {
    if [ -n "$host_ns4" ]; then printf 'nameserver 192.0.2.53\n'; fi
    if [ -n "$host_ns6" ]; then printf 'nameserver 2001:db8::53\n'; fi
    if [ -r /etc/resolv.conf ]; then awk '$1 == "search" || $1 == "options"' /etc/resolv.conf; fi
  } > "$etc/resolv.conf"
  dns_opts=(--dns 192.0.2.53 --dns 2001:db8::53)
  if [ -n "$host_ns4" ]; then dns_opts+=(--dns-forward 192.0.2.53 --dns-host "$host_ns4"); fi
  if [ -n "$host_ns6" ]; then dns_opts+=(--dns-forward 2001:db8::53 --dns-host "$host_ns6"); fi
  resolv=(--ro-bind "$etc/resolv.conf" /etc/resolv.conf)
else
  resolv=(--ro-bind-try /etc/resolv.conf /etc/resolv.conf)
fi
ca=@cacert@/etc/ssl/certs/ca-bundle.crt
# git's global configuration in here: the server's own (credential.helper = jardin) when it
# made one for this session, else none at all.
gitcfg=/dev/null
if [ -n "${JARDIN_GITCONFIG:-}" ] && [ -f "$JARDIN_GITCONFIG" ]; then gitcfg=/run/jardin/gitconfig; fi
args=(
  # pasta made this namespace: --share-net shares it, not this computer's. pasta's own user
  # namespace makes you root in it; --uid and --gid make pi you again, as /etc/passwd says.
  --unshare-all --share-net --die-with-parent --clearenv
  --uid "$(id -u)" --gid "$(id -g)"
  --ro-bind /nix/store /nix/store
  --ro-bind "$etc/passwd" /etc/passwd --ro-bind "$etc/group" /etc/group --ro-bind "$etc/hosts" /etc/hosts
  "${resolv[@]}"
  --ro-bind-try /etc/nsswitch.conf /etc/nsswitch.conf
  --symlink @bash@/bin/sh /bin/sh --symlink @coreutils@/bin/env /usr/bin/env
  --dev /dev --proc /proc
  --tmpfs /home --dir "$home"
  --bind "$PI_AGENT_DIR" "$home/.pi/agent"
  --bind "$st/pi-sessions" "$home/.pi/sessions"
  --bind "$st/pi-live" /run/pi-live
  --ro-bind "$PI_LIVE_EXT" /run/jardin/pi_live.ts
  --ro-bind @piImages@ /run/jardin/pi_images.ts
  --ro-bind "${PI_BACKGROUND_EXT:-@piBackground@}" /run/jardin/pi_background.ts
)
# /tmp: the session's own host folder while it runs (the server puts dropped files there), else
# a tmpfs as before (the sign-in terminal and tests that start the launcher directly).
if [ -n "${JARDIN_TMP_DIR:-}" ] && [ -d "$JARDIN_TMP_DIR" ]; then
  mkdir -p "$JARDIN_TMP_DIR/runtime"
  args+=(--bind "$JARDIN_TMP_DIR" /tmp)
else
  args+=(--tmpfs /tmp --perms 0700 --dir /tmp/runtime)
fi
if [ "$gitcfg" = /run/jardin/gitconfig ]; then
  args+=(--ro-bind "$JARDIN_GITCONFIG" /run/jardin/gitconfig)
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
if [ -f "$PI_SESSION/mounts.tsv" ]; then
  while IFS=$'\t' read -r mode src dest; do
    [ -n "$dest" ] || continue
    if [ "$mode" = rw ]; then args+=(--bind "$src" "$dest"); else args+=(--ro-bind "$src" "$dest"); fi
  done < "$PI_SESSION/mounts.tsv"
else
  args+=(--bind "$ws" "$ws")
fi
args+=(--chdir "$cwd")
# The session's socket and pi's extensions for it, when the server set them up (a session; not
# the terminal where you set up an account). Each Jardin feature is loaded only when the server
# set it up for this session: connected sessions (PI_SESSIONS_EXT), Exa (PI_EXA_EXT), Google
# Drive and Colab (JARDIN_GOOGLE). Jardin's skills chosen for the session are mounted read-only
# at /run/jardin/skills and passed by the server with --skill.
ext=()
if [ -d "$PI_SESSION/skills" ]; then
  args+=(--ro-bind "$PI_SESSION/skills" /run/jardin/skills)
fi
if [ -n "${JARDIN_SOCK:-}" ]; then
  [ -S "$JARDIN_SOCK" ] || { echo "jardin-pi-sandbox: no socket at $JARDIN_SOCK" >&2; exit 1; }
  args+=(
    --ro-bind "$JARDIN_SOCK" /run/jardin/jardin.sock
    --setenv JARDIN_SOCK /run/jardin/jardin.sock
  )
  # The preview broker identifies the connecting Pi process, not Jardin's server.
  if [ -S /run/jardin-forward.sock ]; then
    args+=(--ro-bind /run/jardin-forward.sock /run/jardin/forward.sock
      --ro-bind @piForward@ /run/jardin/pi_forward.ts
      --setenv JARDIN_FORWARD_SOCK /run/jardin/forward.sock)
    ext+=(-e /run/jardin/pi_forward.ts)
  fi
  if [ -n "${PI_SESSIONS_EXT:-}" ] && [ -f "$PI_SESSIONS_EXT" ]; then
    args+=(--ro-bind "$PI_SESSIONS_EXT" /run/jardin/pi_sessions.ts)
    ext+=(-e /run/jardin/pi_sessions.ts)
  fi
  if [ -n "${PI_EXA_EXT:-}" ] && [ -f "$PI_EXA_EXT" ]; then
    args+=(--ro-bind "$PI_EXA_EXT" /run/jardin/pi_exa.ts)
    ext+=(-e /run/jardin/pi_exa.ts)
    if [ -n "${EXA_API_KEY:-}" ]; then
      args+=(--setenv EXA_API_KEY "$EXA_API_KEY")
    fi
  fi
  if [ -n "${JARDIN_GOOGLE:-}" ]; then
    : "${PI_GOOGLE_EXT:?pi_google.ts}"
    args+=(
      --ro-bind "$PI_GOOGLE_EXT" /run/jardin/pi_google.ts
      --setenv JARDIN_GOOGLE "$JARDIN_GOOGLE"
      --setenv JARDIN_GOOGLE_DRIVE_ACCESS "${JARDIN_GOOGLE_DRIVE_ACCESS:-}"
    )
    ext+=(-e /run/jardin/pi_google.ts)
  fi
fi
args+=(
  --setenv HOME "$home" --setenv USER pi --setenv LOGNAME pi
  --setenv PATH "${gpu_path}@piPath@"
  --setenv SHELL @bash@/bin/bash --setenv TERM "${TERM:-xterm-256color}"
  --setenv COLORTERM truecolor --setenv LANG C.UTF-8 --setenv XDG_RUNTIME_DIR /tmp/runtime
  --setenv BROWSER xdg-open
  --setenv PI_CODING_AGENT_DIR "$home/.pi/agent" --setenv PI_CODING_AGENT_SESSION_DIR "$home/.pi/sessions"
  --setenv JARDIN_PI_LIVE /run/pi-live/live.json --setenv PI_SKIP_VERSION_CHECK 1
  --setenv AGY_WORKSPACE "$cwd" --setenv AGY_SESSION_ID "${AGY_SESSION_ID:-}"
  --setenv SSL_CERT_FILE "$ca" --setenv NIX_SSL_CERT_FILE "$ca" --setenv NODE_EXTRA_CA_CERTS "$ca"
  --setenv GIT_CONFIG_GLOBAL "$gitcfg" --setenv NIX_PATH "nixpkgs=@nixpkgs@"
)
# The ports on this computer the account lists, each forwarded from the namespace's own
# 127.0.0.1 to this computer's. Nothing else of this computer is reachable.
forward=()
IFS=, read -ra ports <<< "${JARDIN_PI_PORTS:-}"
for p in "${ports[@]}"; do
  case "$p" in ''|*[!0-9]*) continue ;; esac
  forward+=(-T "$p")
done
# Disable both directions of automatic port discovery. Preview traffic enters
# through the gated connector, never a new listener on the host.
if [ "${#forward[@]}" -eq 0 ]; then forward+=(-T none); fi
exec pasta --config-net --quiet --no-map-gw -t none -u none -U none "${dns_opts[@]}" "${forward[@]}" -- \
  bwrap "${args[@]}" -- "${JARDIN_PI_BIN:-pi}" -e /run/jardin/pi_live.ts -e /run/jardin/pi_images.ts -e /run/jardin/pi_background.ts "${ext[@]}" "$@"
