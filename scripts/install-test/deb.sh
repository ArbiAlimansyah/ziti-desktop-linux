#!/usr/bin/env bash
# Install test for the .deb package on a fresh Ubuntu system (run as root in an
# ubuntu container). Adds the OpenZiti package repository as the README
# describes, installs the package and checks that apt pulls in ziti-edge-tunnel
# and that the app binary finds all of its shared libraries.
set -euo pipefail

deb=$(realpath "${1:?usage: $0 <path to .deb>}")
export DEBIAN_FRONTEND=noninteractive

# A mirror that fails for a moment must not fail the test.
printf 'Acquire::Retries "5";\nAcquire::http::Timeout "30";\nAPT::Update::Error-Mode "any";\n' >/etc/apt/apt.conf.d/80-retries

echo "== base tools"
apt-get update -qq
apt-get install -y -qq curl gpg ca-certificates >/dev/null

echo "== OpenZiti package repository"
curl -sSLf --retry 5 --retry-all-errors -o /tmp/openziti.asc https://get.openziti.io/tun/package-repos.gpg
gpg --dearmor --output /usr/share/keyrings/openziti.gpg /tmp/openziti.asc
echo "deb [signed-by=/usr/share/keyrings/openziti.gpg] https://packages.openziti.org/zitipax-openziti-deb-stable jammy main" >/etc/apt/sources.list.d/openziti.list
apt-get update -qq

echo "== install $(basename "$deb")"
apt-get install -y -qq "$deb" >/dev/null

echo "== ziti-edge-tunnel came in as a dependency"
dpkg-query -W -f='${Package} ${Version}\n' ziti-edge-tunnel
ziti-edge-tunnel version

echo "== the programs find their libraries in the right version"
for program in ziti-desktop ziti-desktop-helper; do
  missing=$(ldd "/usr/bin/$program" 2>&1 | grep 'not found' || true)
  if [ -n "$missing" ]; then
    echo "$missing"
    exit 1
  fi
done

echo "== both services start at boot"
systemctl is-enabled ziti-edge-tunnel ziti-desktop-helper

echo "== the app starts at login, and the package has its licence"
grep -x 'Exec=/usr/bin/ziti-desktop --hidden' /etc/xdg/autostart/ziti-desktop.desktop
# The images leave out the documentation, so the package itself is read.
dpkg-deb -c "$deb" >/tmp/files.txt
grep 'usr/share/doc/ziti-desktop/LICENSE$' /tmp/files.txt
grep 'usr/share/doc/ziti-desktop/NOTICE.md$' /tmp/files.txt
echo "ok"
