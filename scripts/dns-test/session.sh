#!/usr/bin/env bash
# Checks the access of a desktop user who is not in the group ziti. A session on
# seat0 is opened through PAM, the way a login screen does it.
set -euo pipefail

user=$1
dir=/tmp/.ziti
fail=0
result() {
    if [ "$1" = 0 ]; then echo "  ok    $2"; else
        echo "  FAIL  $2"
        fail=1
    fi
}
listed() { getfacl -cp "$dir" 2>/dev/null | grep -q "^user:$user:r-x"; }
as_user() { runuser -u "$user" -- "$@"; }

if id -nG "$user" | tr ' ' '\n' | grep -qx ziti; then echo "  $user is in the group ziti"; exit 1; fi
listed && result 1 "no access without a session" || result 0 "no access without a session"

cat >/etc/pam.d/zd-test <<'PAM'
auth sufficient pam_permit.so
account sufficient pam_permit.so
session required pam_systemd.so class=user type=wayland
PAM
# A container has no virtual terminals, so the session names only its seat.
# One of its programs outlives the logout, like one started with nohup.
systemd-run --quiet --unit=zd-session --property=PAMName=zd-test --property=User="$user" \
    --setenv=XDG_SEAT=seat0 bash -c 'sleep 700 & exec sleep 600'
sleep 6
loginctl list-sessions --no-legend | sed 's/^/    /'
if ! loginctl list-sessions --no-legend | grep -q seat0; then
    result 1 "a session on the local seat exists"
    journalctl -u systemd-logind -u zd-session --no-pager -o cat | tail -5
    exit 1
fi
if listed; then result 0 "a desktop session gives access"; else result 1 "a desktop session gives access"; fi
code=0
as_user python3 - <<'PY' || code=$?
import json, socket
s = socket.socket(socket.AF_UNIX)
s.settimeout(10)
s.connect("/tmp/.ziti/ziti-edge-tunnel.sock")
s.sendall(b'{"Command":"Status","Data":{}}\n')
data = b""
while not data.endswith(b"\n"):
    part = s.recv(65536)
    if not part:
        break
    data += part
assert json.loads(data)["Success"]
PY
result "$code" "the user can talk to the tunnel without the group ziti"

conf=/etc/ziti-desktop/helper.json
mkdir -p "${conf%/*}"
echo '{"socketAccess": false}' >"$conf"
sleep 5
text="the administrator can switch the access off"
if listed; then result 1 "$text"; else result 0 "$text"; fi
code=0
resolvectl domain | grep -F '~app.corp.test' >/dev/null || code=$?
result "$code" "names are routed all the same"
echo '{"socketAccess": fals' >"$conf"
sleep 5
text="a broken file leaves the access on"
if listed; then result 0 "$text"; else result 1 "$text"; fi
code=0
journalctl -u ziti-desktop-helper --no-pager -o cat | grep -F "$conf is not used" >/dev/null || code=$?
result "$code" "and the log tells it"
rm "$conf"

session=$(loginctl list-sessions --no-legend | awk '/seat0/ {print $1; exit}')
systemctl stop zd-session
sleep 5
state=$(loginctl show-session "$session" --property=State --value 2>&1 || true)
code=0
[ "$state" = closing ] || code=1
result "$code" "a program outlives the session (state: $state)"
if listed; then result 1 "the access ends with the session"; else result 0 "the access ends with the session"; fi
pkill -u "$user" -x sleep || true
exit "$fail"
