#!/usr/bin/env bash
# Tests the .deb package against a network that leaks IPv6 answers.
# Usage: run.sh <package.deb> [ubuntu version]    needs podman or docker
#
# PODMAN overrides the command, for example "docker" or a wrapper.
set -euo pipefail

ZITI_VERSION=2.0.9
ZITI_SHA256=630b08e9ae6a3d0e2d95397983fd53794edc4b1f413efbcd03b50869f1fd3c7c

deb=$(realpath "${1:?usage: $0 <package.deb> [ubuntu version]}")
ubuntu=${2:-24.04}
here=$(cd "$(dirname "$0")" && pwd)
tool=${PODMAN:-$(command -v podman || command -v docker)}
cache=${XDG_CACHE_HOME:-$HOME/.cache}/ziti-desktop-dns-test
image=localhost/zd-dns-test:$ubuntu
name=zd-dns-test-$ubuntu-$$

mkdir -p "$cache"
tgz=$cache/ziti-$ZITI_VERSION.tar.gz
if ! echo "$ZITI_SHA256  $tgz" | sha256sum -c --status 2>/dev/null; then
    curl -fsSL -o "$tgz" "https://github.com/openziti/ziti/releases/download/v$ZITI_VERSION/ziti-linux-amd64-$ZITI_VERSION.tar.gz"
    echo "$ZITI_SHA256  $tgz" | sha256sum -c --quiet
fi
tar -xzf "$tgz" -C "$cache" ziti

$tool image inspect "$image" >/dev/null 2>&1 ||
    $tool build --build-arg "UBUNTU=$ubuntu" -t "$image" "$here"

cleanup() { $tool rm -f "$name" >/dev/null 2>&1 || true; }
trap cleanup EXIT

run=(run -d --name "$name" --hostname zd-test --privileged --device /dev/net/tun
    -v "$here:/test:ro" -v "$cache/ziti:/usr/local/bin/ziti:ro" -v "$deb:/root/package.deb:ro")
case $($tool --version) in
*podman*) run+=(--systemd=always) ;;
*) run+=(--cgroupns=host -v /sys/fs/cgroup:/sys/fs/cgroup:rw --tmpfs /run --tmpfs /run/lock) ;;
esac
$tool "${run[@]}" "$image" >/dev/null
$tool exec "$name" bash /test/inside.sh /root/package.deb
