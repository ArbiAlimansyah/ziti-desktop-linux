#!/usr/bin/env bash
# Runs inside the test container, see run.sh. Usage: inside.sh <package.deb>
#
# Real parts: OpenZiti controller, router, hosting side, the packaged
# ziti-edge-tunnel and systemd-resolved. Only the network next to the tunnel is
# played, by wifi.py.
set -euo pipefail

deb=$1
here=$(cd "$(dirname "$0")" && pwd)
work=/root/work
ziti=/usr/local/bin/ziti
mkdir -p "$work"
failures=0

say() { printf '\n== %s\n' "$*"; }
ok() { printf '  ok    %s\n' "$*"; }
bad() {
    printf '  FAIL  %s\n' "$*"
    failures=$((failures + 1))
}
# check <text> <command...>: the command must succeed
check() {
    local text=$1
    shift
    if "$@"; then ok "$text"; else bad "$text"; fi
}
# until_true <seconds> <command...>
until_true() {
    local end=$(($(date +%s) + $1))
    shift
    until "$@"; do
        [ "$(date +%s)" -lt "$end" ] || return 1
        sleep 0.5
    done
}

link() { ip -o link show | awk -F': ' '$2 ~ /^ziti/ {print $2; exit}'; }
domains() { resolvectl domain "$(link)" 2>/dev/null | sed 's/^[^:]*://'; }
routed() { domains | tr ' ' '\n' | grep -qxF -- "~$1"; }
not_routed() { ! routed "$1"; }
# addresses <name>: what programs get, IPv4 and IPv6
addresses() { getent ahosts "$1" | awk '{print $1}' | sort -u; }
page() { curl -s -m 8 "http://$1/" || true; }

# network_first <name>: the DNS server of the network was faster once, so its
# answer is in the cache of systemd-resolved. From then on it beats the tunnel
# until the answer expires: the first page of a user opens, the next ones fail.
network_first() { resolvectl query -i wlan0 "$1" >/dev/null 2>&1 || true; }

# leaks <name> <count>: count lookups that return anything outside the tunnel
leaks() {
    local n=0
    network_first "$1"
    for _ in $(seq "$2"); do
        if addresses "$1" | grep -qvE '^100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.'; then n=$((n + 1)); fi
    done
    echo "$n"
}
no_leak() { [ "$(leaks "$1" "$2")" = 0 ]; }
is_page() {
    network_first "$1"
    [ "$(page "$1")" = "$2" ]
}
tunnel_up() { [ -n "$(link)" ] && addresses app.corp.test | grep -q '^100\.'; }
# log_lines <text>: number of lines in the log of the helper with the text
log_lines() { journalctl -u ziti-desktop-helper --no-pager -o cat | grep -cF -- "$1" || true; }
more_lines() { [ "$(log_lines "$1")" -gt "$2" ]; }
# passes_on: the tunnel has a server for names without a service
passes_on() { resolvectl query --cache=no -i "$(link)" www.app.corp.test >/dev/null 2>&1; }
passes_nothing_on() { ! passes_on; }
no_domains() { [ -z "$(resolvectl domain "$1" | sed 's/^[^:]*://' | tr -d ' ')" ]; }
default_route() { resolvectl default-route "$(link)" | grep "$1\$" >/dev/null; }
helper_active() { systemctl is-active --quiet ziti-desktop-helper; }

# `ip netns exec` mounts /sys again, which a rootless container may not do.
in_wifi() { nsenter --net=/run/netns/wifi -- "$@"; }

wifi() {
    say "network with DNS64, like a phone hotspot"
    ip netns add wifi
    ip link add wlan0 type veth peer name gw netns wifi
    ip addr add 172.20.10.2/28 dev wlan0
    ip -6 addr add 2001:db8:10::2/64 dev wlan0 nodad
    ip link set wlan0 up
    in_wifi ip addr add 172.20.10.1/28 dev gw
    in_wifi ip -6 addr add 2001:db8:10::1/64 dev gw nodad
    in_wifi ip link set lo up
    in_wifi ip link set gw up
    in_wifi ip addr add 203.0.113.10/32 dev lo
    in_wifi ip -6 addr add 64:ff9b::cb00:710a/128 dev lo nodad
    ip route add 203.0.113.10/32 via 172.20.10.1
    # The other VPN; its interface gets a DNS server only during its tests.
    ip link add vpn0 type veth peer name gwv netns wifi
    ip addr add 10.99.0.2/24 dev vpn0
    ip link set vpn0 up
    in_wifi ip addr add 10.99.0.1/24 dev gwv
    in_wifi ip link set gwv up
    in_wifi ip addr add 203.0.113.20/32 dev lo
    ip route add 203.0.113.20/32 via 10.99.0.1
    ip -6 route add 64:ff9b::/96 via 2001:db8:10::1
    in_wifi python3 "$here/wifi.py" "$work/wifi-dns.log" >"$work/wifi.log" 2>&1 &
    resolvectl dns wlan0 172.20.10.1
    resolvectl default-route wlan0 yes
    # No other interface may answer, so the test does not depend on the host.
    for other in $(ls /sys/class/net); do
        case $other in lo | wlan0 | vpn0 | ziti*) ;; *)
            resolvectl default-route "$other" no 2>/dev/null || true
            resolvectl dns "$other" "" 2>/dev/null || true
            ;;
        esac
    done
    # The container tool mounts this file, so it cannot become the usual link.
    # A line "search ." from the stub file would count as the global domain
    # "~.", which the tunnel then copies, unlike on a normal installation.
    printf 'nameserver 127.0.0.53\noptions edns0 trust-ad\n' >/etc/resolv.conf
    resolvectl flush-caches
    until_true 10 is_page plain.example BYPASS
}

network() {
    say "OpenZiti network"
    "$ziti" edge quickstart --home "$work/qs" --ctrl-address 127.0.0.1 --router-address 127.0.0.1 \
        --ctrl-port 1280 --router-port 3022 >"$work/quickstart.log" 2>&1 &
    login() { "$ziti" edge login 127.0.0.1:1280 -u admin -p admin -y >/dev/null 2>&1; }
    until_true 90 login
    "$ziti" edge create identity user -a users -o "$work/user.jwt" >/dev/null
    "$ziti" edge create identity host -a hosts -o "$work/host.jwt" >/dev/null
    "$ziti" edge enroll "$work/host.jwt" -o "$work/host.json" >/dev/null 2>&1
    service app '"app.corp.test"'
    service wildcard '"*.stg.corp.test"'
    "$ziti" edge create service-policy dial Dial --identity-roles '#users' --service-roles '#all' >/dev/null
    "$ziti" edge create service-policy bind Bind --identity-roles '#hosts' --service-roles '#all' >/dev/null
    "$ziti" edge create edge-router-policy all --identity-roles '#all' --edge-router-roles '#all' >/dev/null
    "$ziti" edge create service-edge-router-policy all --service-roles '#all' --edge-router-roles '#all' >/dev/null
    mkdir -p "$work/web" && echo TUNNEL >"$work/web/index.html"
    python3 -m http.server 8080 --bind 127.0.0.1 --directory "$work/web" >/dev/null 2>&1 &
    # A host that starts before the router knows the policies retries with
    # growing pauses, so it is started again instead of waited for.
    local host
    for _ in 1 2 3 4 5 6; do
        "$ziti" tunnel host -i "$work/host.json" >"$work/host.log" 2>&1 &
        host=$!
        if until_true 15 terminators 2; then return; fi
        kill "$host"
        wait "$host" 2>/dev/null || true
    done
    echo "the services have no host"
    exit 1
}
terminators() { [ "$("$ziti" edge list terminators -j 2>/dev/null | python3 -c 'import json, sys; print(len(json.load(sys.stdin)["data"]))')" -ge "$1" ]; }

# service <name> <addresses as JSON list items>
service() {
    "$ziti" edge create config "$1-intercept" intercept.v1 \
        "{\"protocols\":[\"tcp\"],\"addresses\":[$2],\"portRanges\":[{\"low\":80,\"high\":80}]}" >/dev/null
    "$ziti" edge create config "$1-host" host.v1 '{"protocol":"tcp","address":"127.0.0.1","port":8080}' >/dev/null
    "$ziti" edge create service "$1" --configs "$1-intercept,$1-host" -a all >/dev/null
}

wait_boot() {
    until_true 30 systemctl show-environment >/dev/null 2>&1
    # "degraded" is normal in a container.
    timeout 60 systemctl is-system-running --wait >/dev/null 2>&1 || true
    systemctl start systemd-resolved
    # Container images forbid packages to start services; computers do not.
    rm -f /usr/sbin/policy-rc.d
}

desktop_session() {
    # A user who is not in the group ziti, with a session on the local seat.
    useradd --create-home --uid 1500 --shell /bin/bash person
    loginctl show-seat seat0 >/dev/null 2>&1 || true
}

wait_boot
. /etc/os-release
say "$PRETTY_NAME, $(systemctl --version | head -1)"
wifi
network
desktop_session

say "ziti-edge-tunnel alone, as it is today"
apt-get install -y /opt/debs/*.deb >"$work/tunnel.log" 2>&1 || { tail -20 "$work/tunnel.log"; exit 1; }
install -o ziti -g ziti -m 0660 "$work/user.jwt" /opt/openziti/etc/identities/user.jwt
systemctl start ziti-edge-tunnel
check "the tunnel answers for app.corp.test" until_true 60 tunnel_up
# On systemd 259 the network can win right away, so the cache starts empty.
first_page() {
    resolvectl flush-caches
    [ "$(page app.corp.test)" = TUNNEL ]
}
check "a page can come through the tunnel" until_true 30 first_page
before=$(leaks app.corp.test 20)
echo "  $before of 20 lookups got an address outside the tunnel"
addresses app.corp.test | sed 's/^/    /'
check "the problem shows: lookups leak without the helper" test "$before" = 20
check "the problem shows: a program ends up outside the tunnel" is_page app.corp.test BYPASS

say "install the package"
systemctl stop ziti-edge-tunnel
apt-get install -y "$deb" >"$work/install.log" 2>&1 || { tail -30 "$work/install.log"; exit 1; }
check "the tunnel runs after the install, nobody started it" until_true 30 systemctl is-active --quiet ziti-edge-tunnel
check "the tunnel starts at boot" systemctl is-enabled --quiet ziti-edge-tunnel
check "the helper runs" until_true 20 helper_active
check "the helper starts at boot" systemctl is-enabled --quiet ziti-desktop-helper
runs_as_ziti() { [ "$(ps -o user= -C ziti-desktop-he | sort -u)" = ziti ]; }
check "the helper runs as the user ziti, not as root" until_true 10 runs_as_ziti
until_true 60 tunnel_up || true
check "exact names are routed to the tunnel" until_true 30 routed app.corp.test
check "wildcards are routed to the tunnel" until_true 10 routed stg.corp.test
autostart=/etc/xdg/autostart/ziti-desktop.desktop
check "the app starts at the login of every user" grep -qx 'Exec=/usr/bin/ziti-desktop --hidden' "$autostart"
# Container images leave out the documentation, so the package itself is read.
dpkg-deb -c "$deb" >"$work/files.txt"
for file in LICENSE NOTICE.md; do
    check "the package has the file $file" grep -q "usr/share/doc/ziti-desktop/$file\$" "$work/files.txt"
done

say "names after the install"
check "0 of 100 lookups leak: exact name" no_leak app.corp.test 100
check "0 of 100 lookups leak: name below a wildcard" no_leak db.stg.corp.test 100
check "the page comes through the tunnel: exact name" is_page app.corp.test TUNNEL
check "the page comes through the tunnel: wildcard" is_page web.stg.corp.test TUNNEL
check "10 pages in a row come through the tunnel" bash -c 'for _ in $(seq 10); do [ "$(curl -s -m 8 http://app.corp.test/)" = TUNNEL ] || exit 1; done'
check "other names still use the network" is_page plain.example BYPASS
check "names of the company without a service still use the network" is_page public.corp.test BYPASS

say "the check of the app"
# state <expected>: the same code that the window uses
state() { { ziti-desktop-helper --check 2>/dev/null || true; } | python3 -c 'import json, sys; r = json.load(sys.stdin); print(r["state"], len(r["bypassed"]), r["helperRunning"])' | grep -qx "$1"; }
check "it finds nothing wrong" state "ok 0 True"
systemctl stop ziti-desktop-helper
network_first app.corp.test
check "it finds the bypass when the helper is stopped" state "bypassed 1 False"
resolvectl flush-caches
check "it finds names without a route before anything leaks" state "not_routed 0 False"
systemctl start ziti-desktop-helper
until_true 20 routed app.corp.test || true
resolvectl domain wlan0 '~stg.corp.test'
check "it finds another interface with the same names" state "contested 0 True"
resolvectl domain wlan0 ""
check "it is satisfied again" until_true 10 state "ok 0 True"

say "the app itself"
Xvfb :9 -screen 0 1100x750x24 >/dev/null 2>&1 &
sleep 2
app_runs() {
    local code=0
    DISPLAY=:9 timeout 12 dbus-run-session -- ziti-desktop >"$work/app.log" 2>&1 || code=$?
    [ "$code" = 124 ] && ! grep -qiE "not found|panicked" "$work/app.log"
}
if app_runs; then ok "it starts and keeps running"; else
    bad "it starts and keeps running"
    tail -5 "$work/app.log"
fi

say "names below an exact name, which the tunnel refuses by itself"
check "they are known to the network and still open" until_true 5 is_page www.app.corp.test BYPASS
: >"$work/wifi-dns.log"
addresses new.stg.corp.test >/dev/null
for type in HTTPS SVCB AAAA A; do resolvectl query --cache=no --type="$type" app.corp.test >/dev/null 2>&1 || true; done
check "the network sees no query for the address of a tunnel name" bash -c "! grep -E ' (new.stg|app).corp.test' $work/wifi-dns.log"

say "the tunnel drops the domains"
resolvectl domain "$(link)" ""
check "they are back within 1 second" until_true 1 routed app.corp.test

say "another interface comes up: the tunnel drops the domains 3 seconds later"
wipes() { journalctl -u ziti-edge-tunnel --since "$1" --no-pager -o cat | grep -c 'empty domain' || true; }
ip link add dummy7 type dummy && ip link set dummy7 up
leaked=0
for _ in $(seq 60); do
    network_first app.corp.test
    if ! addresses app.corp.test | grep -qvE '^100\.'; then :; else leaked=$((leaked + 1)); fi
    sleep 0.1
done
echo "  $leaked of 60 lookups during 6 seconds leaked"
check "at most one lookup leaks around the change" test "$leaked" -le 1
ip link del dummy7
sleep 4
check "names are routed afterwards" routed app.corp.test

say "a new service"
service later '"later.corp.test"'
check "it is routed without any action" until_true 45 routed later.corp.test
until_true 30 terminators 3 || true
check "its page comes through the tunnel" until_true 15 is_page later.corp.test TUNNEL
"$ziti" edge delete service later >/dev/null
check "it is released after its removal" until_true 60 not_routed later.corp.test

say "another VPN with names of its own"
resolvectl dns vpn0 10.99.0.1
resolvectl domain vpn0 '~corp.test'
resolvectl default-route vpn0 no
sleep 5
resolvectl flush-caches
page_now() { [ "$(page "$1")" = "$2" ]; }
check "names of services use the tunnel" page_now app.corp.test TUNNEL
check "names below them, without a service, use the VPN" page_now www.app.corp.test VPN
check "names of the VPN use the VPN" page_now intra.corp.test VPN
resolvectl domain vpn0 '~.'
# The tunnel looks at the domains of others only after an interface changes.
ip link add dummy8 type dummy && ip link set dummy8 up
sleep 6
echo "  domains of the tunnel:$(domains)"
resolvectl flush-caches
: >"$work/wifi-dns.log"
for n in 1 2 3 4 5 6 7 8 9 10; do resolvectl query --cache=no plain.example >/dev/null 2>&1 || true; done
check "a VPN for everything gets all other names" page_now plain.example VPN
check "the network sees none of them" bash -c "! grep -q '^[0-9]* plain.example' $work/wifi-dns.log"
check "names of services still use the tunnel" page_now app.corp.test TUNNEL
ip link del dummy8
resolvectl domain vpn0 ""
resolvectl dns vpn0 ""
sleep 4
resolvectl flush-caches
check "the network is back in use after the VPN" page_now www.app.corp.test BYPASS

say "domains of others stay"
resolvectl domain "$(link)" '~keep.example' '~app.corp.test' '~stg.corp.test'
sleep 4
check "a domain set by someone else is kept" routed keep.example
resolvectl domain "$(link)" ""
until_true 6 routed app.corp.test || true

say "domains of others that cover all names"
systemctl stop ziti-desktop-helper
check "the tunnel alone refuses other names" passes_nothing_on
resolvectl domain "$(link)" '~corp.test'
systemctl start ziti-desktop-helper
check "with the helper it passes them on" until_true 20 passes_on
check "the helper has no domain to note" test ! -e /run/ziti-desktop-helper/domains.json
systemctl stop ziti-desktop-helper
check "a stop takes the server away from the tunnel all the same" passes_nothing_on
resolvectl domain "$(link)" ""
systemctl start ziti-desktop-helper
until_true 20 routed app.corp.test || true

say "more names than the system takes"
service many "$(seq -s, -f '"h%g.many.test"' 1001 1245)"
check "the tunnel becomes a default route" until_true 60 default_route yes
"$ziti" edge delete service many >/dev/null
check "it is none after the names are gone" until_true 90 default_route no
check "names are routed" until_true 10 routed app.corp.test
systemctl restart ziti-desktop-helper
until_true 20 routed app.corp.test || true
check "it is none after a restart of the helper" until_true 10 default_route no
systemctl stop ziti-desktop-helper
check "it is one again without the helper" default_route yes
check "the tunnel answers without the helper" until_true 10 tunnel_up
systemctl start ziti-desktop-helper

say "restart of the tunnel"
systemctl restart ziti-edge-tunnel
check "names are routed again" until_true 60 routed app.corp.test
check "0 of 30 lookups leak" no_leak app.corp.test 30

say "restart of systemd-resolved"
systemctl restart systemd-resolved
sleep 1
check "names are routed again" until_true 60 routed app.corp.test

say "a network that hands out the DNS address of the tunnel"
tunnel_dns=$(resolvectl dns "$(link)" | sed 's/^[^:]*: *//')
resolvectl dns wlan0 172.20.10.1 "$tunnel_dns"
resolvectl dns vpn0 "$tunnel_dns"
resolvectl default-route vpn0 no
# systemd-resolved lists the interfaces in an order that changes with each start.
for n in 1 2 3; do
    systemctl restart systemd-resolved
    sleep 1
    resolvectl domain "$(link)" ""
    check "start $n: names are routed to the tunnel" until_true 20 routed app.corp.test
    sleep 4
    check "start $n: the other interfaces get no names" eval "no_domains wlan0 && no_domains vpn0"
done
check "the check of the app takes the right interface" until_true 10 state "ok 0 True"
check "0 of 30 lookups leak" no_leak app.corp.test 30
check "names below an exact name still use the network" until_true 10 page_now www.app.corp.test BYPASS
resolvectl dns wlan0 172.20.10.1
resolvectl dns vpn0 ""

say "a network with the name of a service as its search domain"
claims=$(log_lines "wlan0 claims names")
releases=$(log_lines "no other interface claims names")
resolvectl domain wlan0 app.corp.test
check "the helper logs it" until_true 10 more_lines "wlan0 claims names" "$claims"
sleep 7
check "it logs it once" test "$(log_lines "wlan0 claims names")" = "$((claims + 1))"
check "the domain of the network stays" eval "! no_domains wlan0"
resolvectl domain wlan0 ""
check "it logs the end" until_true 10 more_lines "no other interface claims names" "$releases"

say "a tunnel with a DNS server from its administrator"
mkdir -p /etc/systemd/system/ziti-edge-tunnel.service.d
cat >/etc/systemd/system/ziti-edge-tunnel.service.d/upstream.conf <<'UNIT'
[Service]
ExecStart=
ExecStart=/opt/openziti/bin/ziti-edge-tunnel run --verbose=info --dns-ip-range=100.64.0.1/10 --identity-dir=/opt/openziti/etc/identities --dns-upstream=172.20.10.1
UNIT
systemctl daemon-reload
systemctl restart ziti-edge-tunnel
check "names are routed" until_true 60 routed app.corp.test
check "0 of 30 lookups leak" no_leak app.corp.test 30
check "names below an exact name use that server" page_now www.app.corp.test BYPASS
# One line at the start of the tunnel, and none from the helper.
changes() { journalctl _PID="$(systemctl show -p MainPID --value ziti-edge-tunnel)" --no-pager -o cat | grep -c 'DNS upstream' || true; }
systemctl restart ziti-desktop-helper
sleep 5
check "the helper does not replace the server" test "$(changes)" = 1
rm -r /etc/systemd/system/ziti-edge-tunnel.service.d
systemctl daemon-reload
systemctl restart ziti-edge-tunnel
until_true 60 routed app.corp.test || true

say "a system without systemd-resolved"
helper_pid=$(systemctl show -p MainPID --value ziti-desktop-helper)
systemctl stop systemd-resolved
sleep 7
check "a stopped systemd-resolved stays stopped" bash -c '! systemctl is-active --quiet systemd-resolved'
systemctl mask --now --runtime systemd-resolved >/dev/null 2>&1
sleep 66
check "the helper keeps running" test "$helper_pid" = "$(systemctl show -p MainPID --value ziti-desktop-helper)"
systemctl unmask --runtime systemd-resolved >/dev/null 2>&1
systemctl start systemd-resolved
resolvectl dns wlan0 172.20.10.1
resolvectl default-route wlan0 yes
systemctl restart ziti-edge-tunnel
check "names are routed when it is back" until_true 60 routed app.corp.test

say "the tunnel stops"
systemctl stop ziti-edge-tunnel
check "names fall back to the network" until_true 10 is_page app.corp.test BYPASS
systemctl start ziti-edge-tunnel
check "names are routed after the start" until_true 60 routed app.corp.test

say "the helper stops"
systemctl stop ziti-desktop-helper
check "its domains are gone" not_routed app.corp.test
systemctl start ziti-desktop-helper
check "they return with the helper" until_true 20 routed app.corp.test
# systemd 249 reports an error when a process is already gone.
systemctl kill --signal=KILL ziti-desktop-helper || true
check "the helper comes back after a crash" until_true 20 helper_active
check "names are routed after the crash" until_true 20 routed app.corp.test
systemctl stop ziti-desktop-helper
check "domains from before the crash are gone after a stop" not_routed app.corp.test
systemctl start ziti-desktop-helper
until_true 20 routed app.corp.test || true

say "access of the desktop user"
"$here/session.sh" person || bad "session of the desktop user"

say "a user creates the directory of the sockets before the tunnel"
systemctl stop ziti-edge-tunnel
rm -rf /tmp/.ziti
runuser -u person -- mkdir /tmp/.ziti
check "the helper logs it" until_true 10 more_lines "belongs to another user" 0
# The same call as at boot, where it runs before any login.
systemd-tmpfiles --create ziti-desktop.conf
check "the directory belongs to the tunnel" test "$(stat -c %U:%G:%a /tmp/.ziti)" = ziti:ziti:750
systemctl start ziti-edge-tunnel
check "names are routed after the start" until_true 60 routed app.corp.test

say "sandbox of the helper"
systemd-analyze security --no-pager ziti-desktop-helper 2>/dev/null | tail -1 | sed 's/^/  /'
pid=$(systemctl show -p MainPID --value ziti-desktop-helper)
check "it cannot read the identity keys" bash -c "! nsenter -t $pid -m setpriv --reuid ziti --regid ziti --clear-groups ls /opt/openziti/etc/identities/ >/dev/null 2>&1"
echo "  capabilities: $(grep CapEff /proc/"$pid"/status | awk '{print $2}')"

say "install again and remove"
apt-get install -y --reinstall "$deb" >"$work/reinstall.log" 2>&1
check "the helper runs after a reinstall" until_true 20 helper_active
check "the reinstall did not restart the tunnel" until_true 15 routed app.corp.test
since=$(systemctl show -p ActiveEnterTimestampMonotonic --value ziti-edge-tunnel)
apt-get install -y --reinstall "$deb" >/dev/null 2>&1
check "the tunnel keeps running through an upgrade" test "$since" = "$(systemctl show -p ActiveEnterTimestampMonotonic --value ziti-edge-tunnel)"
until_true 20 routed app.corp.test || true
apt-get remove -y ziti-desktop >"$work/remove.log" 2>&1
check "the package leaves no domains behind" not_routed app.corp.test
check "the package leaves no autostart file behind" test ! -e "$autostart"
check "the tunnel refuses other names again, as before the package" bash -c '! resolvectl query --cache=no -i "$(ls /sys/class/net | grep ^ziti)" www.app.corp.test >/dev/null 2>&1'
check "the tunnel still runs after the removal" systemctl is-active --quiet ziti-edge-tunnel
check "no access list is left" bash -c '! getfacl -cp /tmp/.ziti 2>/dev/null | grep -q "^user:[^:]"'

say "install on top of a version without scripts"
systemctl disable --now ziti-edge-tunnel >/dev/null 2>&1
mkdir -p "$work/old/DEBIAN"
printf 'Package: ziti-desktop\nVersion: 0.3.1\nArchitecture: amd64\nMaintainer: test\nDescription: old\n' >"$work/old/DEBIAN/control"
dpkg-deb -b "$work/old" "$work/old.deb" >/dev/null
dpkg --purge ziti-desktop >/dev/null 2>&1 || true
dpkg -i "$work/old.deb" >/dev/null 2>&1
apt-get install -y "$deb" >"$work/upgrade.log" 2>&1
check "the upgrade starts the tunnel" until_true 20 systemctl is-active --quiet ziti-edge-tunnel
check "the upgrade starts the helper" until_true 20 helper_active
systemctl disable --now ziti-edge-tunnel >/dev/null 2>&1
apt-get install -y --reinstall "$deb" >/dev/null 2>&1
check "a tunnel that was switched off stays off in the next upgrade" bash -c '! systemctl is-active --quiet ziti-edge-tunnel && ! systemctl is-enabled --quiet ziti-edge-tunnel'

say "autostart file of the administrator"
check "an upgrade from a version without the file brings it" test -e "$autostart"
dpkg --force-downgrade -i "$work/old.deb" >"$work/back.log" 2>&1
check "going back to a version without the file removes it" test ! -e "$autostart"
apt-get install -y "$deb" >/dev/null 2>&1
check "the next upgrade brings it again" test -e "$autostart"
rm -f "$autostart"
apt-get install -y --reinstall "$deb" >/dev/null 2>&1
check "a deleted file stays away in an upgrade" test ! -e "$autostart"
dpkg --force-downgrade -i "$work/old.deb" >"$work/back.log" 2>&1
apt-get install -y "$deb" >/dev/null 2>&1
check "a deleted file stays away after going back and forth" test ! -e "$autostart"
echo "Hidden=true" >"$autostart"
apt-get install -y --reinstall "$deb" >/dev/null 2>&1
check "a changed file stays as it is in an upgrade" test "$(cat "$autostart")" = "Hidden=true"

apt-get purge -y ziti-desktop >"$work/purge.log" 2>&1
check "purge leaves no unit behind" bash -c '! systemctl cat ziti-desktop-helper >/dev/null 2>&1'
check "purge leaves no other file behind" test ! -e "$autostart" -a ! -e /var/lib/ziti-desktop -a ! -e /usr/share/ziti-desktop -a ! -e /usr/lib/tmpfiles.d/ziti-desktop.conf

say "install while an older tunnel runs"
running_tunnel() { "/proc/$(systemctl show -p MainPID --value ziti-edge-tunnel)/exe" version 2>/dev/null; }
runs_version() { [ "$(running_tunnel)" = "v$1" ]; }
dpkg --force-downgrade -i /opt/old/*.deb >"$work/downgrade.log" 2>&1 || tail -5 "$work/downgrade.log"
systemctl daemon-reload
systemctl enable --now ziti-edge-tunnel >/dev/null 2>&1
check "the old tunnel runs" until_true 20 runs_version 1.20.0
apt-get install -y /opt/debs/ziti-edge-tunnel_*.deb "$deb" >"$work/old-tunnel.log" 2>&1 || tail -5 "$work/old-tunnel.log"
new=$(dpkg-query -W -f='${Version}' ziti-edge-tunnel)
check "version $new runs after the install" until_true 20 runs_version "$new"

say "log of the helper"
journalctl -u ziti-desktop-helper --no-pager -o cat | sort | uniq -c | sort -rn | head -15 | sed 's/^/  /'

if [ "$failures" -gt 0 ]; then
    echo
    echo "$failures checks failed"
    exit 1
fi
echo
echo "all checks passed"
