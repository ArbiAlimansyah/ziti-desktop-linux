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
# The tag changes with the file, so an old image is never used for a new test.
image=localhost/zd-dns-test:$ubuntu-$(sha256sum "$here/Containerfile" | cut -c1-12)
name=zd-dns-test-$ubuntu-$$

# retry <command...>: downloads fail now and then on a shared runner
retry() {
    local attempt
    for attempt in 1 2 3; do
        "$@" && return
        echo "attempt $attempt failed: $1 $2"
        sleep $((attempt * 10))
    done
    return 1
}

# Shows the reason of a failure on the page of the run, which needs no login.
annotate() {
    local text
    text=$({
        grep '^  FAIL' "$1" || true
        tail -n 20 "$1"
    } | tr -d '\r' | sed 's/%/%25/g' | awk '{printf "%s%%0A", $0}')
    echo "::error title=dns-test on Ubuntu $ubuntu::$text"
}

main() {
    mkdir -p "$cache"
    tgz=$cache/ziti-$ZITI_VERSION.tar.gz
    if ! echo "$ZITI_SHA256  $tgz" | sha256sum -c --status 2>/dev/null; then
        curl -fsSL --retry 5 --retry-all-errors -o "$tgz" "https://github.com/openziti/ziti/releases/download/v$ZITI_VERSION/ziti-linux-amd64-$ZITI_VERSION.tar.gz"
        echo "$ZITI_SHA256  $tgz" | sha256sum -c --quiet
    fi
    # Unpacked aside and moved, because several runs can share the cache.
    unpack=$(mktemp -d "$cache/unpack.XXXXXX")
    tar -xzf "$tgz" -C "$unpack" ziti
    mv -f "$unpack/ziti" "$cache/ziti"
    rmdir "$unpack"

    $tool image inspect "$image" >/dev/null 2>&1 ||
        retry $tool build --build-arg "UBUNTU=$ubuntu" -t "$image" "$here"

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
}

log=$(mktemp)
# `main || ...` would switch `set -e` off inside of it.
set +e
(
    set -e
    main
) 2>&1 | tee "$log"
code=${PIPESTATUS[0]}
if [ "$code" != 0 ] && [ -n "${GITHUB_ACTIONS:-}" ]; then annotate "$log"; fi
rm -f "$log"
exit "$code"
