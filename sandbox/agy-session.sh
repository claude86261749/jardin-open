# jardin-agy-session: inside an agy session's sandbox, on a private D-Bus session: a keyring of
# the session's own (agy keeps its sign-in there), the guard as an HTTP proxy on 127.0.0.1:3128,
# then the verified agy.
keyrings="$HOME/.local/share/keyrings"
mkdir -p "$keyrings"
rm -f "$keyrings"/*.temp-*
settle() {
  for _ in $(seq 50); do
    if [ -e "$keyrings/login.keyring" ] && ! ls "$keyrings"/*.temp-* >/dev/null 2>&1; then return 0; fi
    sleep 0.1
  done
}
# The guard, seen in here as an ordinary HTTP proxy on 127.0.0.1:3128.
socat TCP-LISTEN:3128,bind=127.0.0.1,fork,reuseaddr UNIX-CONNECT:/run/guard.sock 2>/dev/null &
for _ in $(seq 50); do (exec 3<>/dev/tcp/127.0.0.1/3128) 2>/dev/null && break; sleep 0.1; done
eval "$(printf '%s' agy-sandbox | gnome-keyring-daemon --unlock --components=secrets --daemonize)"
export GNOME_KEYRING_CONTROL
settle
status=0
"${JARDIN_AGY_BIN:?}" "$@" || status=$?
settle
exit "$status"
