#!/usr/bin/env bash
# Install test for the .deb package on a fresh Ubuntu system (run as root in an
# ubuntu container). Adds the OpenZiti package repository as the README
# describes, installs the package and checks that apt pulls in ziti-edge-tunnel
# and that the app binary finds all of its shared libraries.
set -euo pipefail

deb=$(realpath "${1:?usage: $0 <path to .deb>}")
export DEBIAN_FRONTEND=noninteractive

echo "== base tools"
apt-get update -qq
apt-get install -y -qq curl gpg ca-certificates >/dev/null

echo "== OpenZiti package repository"
curl -sSLf https://get.openziti.io/tun/package-repos.gpg | gpg --dearmor --output /usr/share/keyrings/openziti.gpg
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
echo "ok"
