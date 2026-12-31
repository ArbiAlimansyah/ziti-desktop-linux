# ziti-desktop

Desktop app for the [OpenZiti](https://openziti.io) tunnel daemon `ziti-edge-tunnel` on Linux.

The app does not carry traffic. It connects to the command socket of a running `ziti-edge-tunnel` service and shows its state. It can:

- add and remove identities, from a token file or by controller URL with an identity provider,
- list the services of each identity and check their health,
- sign in identities that use an external identity provider,
- pause the tunnel,
- warn when names of the services are resolved outside of the tunnel,
- show tunnel events and the service log,
- send desktop notifications for sign-in prompts and service changes.

Ubuntu 22.04, 24.04 and 26.04 on x86_64 and arm64 are supported. Windows and macOS are not.

## Install

The app needs `ziti-edge-tunnel` 1.22.1 or newer. The packages of this repository do not contain it. Add the OpenZiti package repository as described in the [OpenZiti Linux tunneler documentation](https://openziti.io/docs/reference/tunnelers/linux/). Then download the package for your system from the [releases](https://github.com/ArbiAlimansyah/ziti-desktop-linux/releases) and install it.

### Debian and Ubuntu

```sh
sudo apt install ./ziti-desktop_*_amd64.deb
```

This also installs and starts `ziti-edge-tunnel`. Then open the app, choose "Add by URL" and enter the address of your controller. With an `enrollment.json` nobody has to type it, see [Settings for all users](#settings-for-all-users). Ubuntu 22.04, 24.04 and 26.04 are tested. When a `ziti-edge-tunnel` older than 1.22.1 is running, the installation updates and restarts it, which interrupts open connections once. A supported version keeps running.

From the next login on, the app starts hidden in the panel for every user, see [Settings for all users](#settings-for-all-users).

The package contains the system service `ziti-desktop-helper`. It runs as the user `ziti`, not as root, and does two things:

- **It routes the names of your services to the tunnel.** `ziti-edge-tunnel` registers its DNS server with systemd-resolved, but without the names it is responsible for. The system then also asks the DNS server of the network. If that one answers with an IPv6 address, programs prefer it and connect around the tunnel. This happens with public names, and on phone hotspots with NAT64 for every name. The helper sets the names as routing domains of the tunnel interface and keeps them up to date. When the tunnel stops, all names use the network again. Names without a service keep going to the DNS server that is responsible for them, also with another VPN. A server that must be asked with encryption (`DNSOverTLS=yes`) is not asked for names below a service name, such as `www.app.example.com` for a service `app.example.com`; these are refused. See [ziti-tunnel-sdk-c#798](https://github.com/openziti/ziti-tunnel-sdk-c/issues/798).
- **It gives the users of local desktop sessions access to the tunnel**, so nobody has to join the group `ziti`. The access ends when the user logs out, but a connection that a program holds open at that time is not cut. A user in the background after a switch keeps the access. It can be switched off, see [Settings for all users](#settings-for-all-users).

**On a shared laptop** the tunnel belongs to the computer, not to one user. Every user with a desktop session sees the identities of the others, can use their services, switch them off or remove them, and can add an identity whose services apply to the whole computer. While a user sets up MFA, programs of other logged-in users can read the secret and the recovery codes. Switch the access off when this is not acceptable.

`ziti-desktop-helper --check` prints the state of the name resolution for the support. It changes nothing.

### Settings for all users

With `/etc/ziti-desktop/enrollment.json` the start page shows a sign-in button, and nobody has to type an address:

```json
{ "controllerUrl": "https://controller.example.com", "provider": "idp" }
```

A user can have an own `enrollment.json` in the app config directory (`~/.config/tech.chronolite.zitidesktop/`), which is used instead. `name` sets the name of the identity on this computer; the default is the account name.

`/etc/ziti-desktop/helper.json` switches the access of the desktop users to the tunnel off. The names of the services are still routed:

```json
{ "socketAccess": false }
```

The file has to be readable for the user `ziti` (mode 0644) and works within a few seconds. Members of the group `ziti` keep their access. All others can then neither sign in nor see the state of the tunnel in the app. Without the file, or when it is broken, the access stays on; the log of the service (`journalctl -u ziti-desktop-helper`) tells when the file is not used.

`/etc/xdg/autostart/ziti-desktop.desktop` starts the app hidden in the panel when a user logs in. Delete the file to switch this off for all users, or change it; an upgrade keeps both choices. A file with the same name in `~/.config/autostart/` takes its place for one user.

The app shows the daemon version under Settings. It warns on the start page when the daemon is older than 1.22.1.

## Support

"Copy support report" under Settings collects the versions, the state of each identity, the DNS check and the last events. It contains the names of identities and services, but no tokens and no addresses.

An administrator finds the logs with `journalctl -u ziti-edge-tunnel` and `journalctl -u ziti-desktop-helper`. At the levels debug and trace the log of the tunnel contains tokens, MFA codes and sign-in pages. The app hides such lines, `journalctl` does not. Do not pass them on.

**A service is refused at once (`Connection refused`) while others work:** look for its name in `/etc/hosts`. The tunnel hands out the addresses of the services (`100.64.0.0/10` by default) anew after a restart or a sign-in, so an address written there soon belongs to another service. Remove the line; the helper routes the name. `ziti-desktop-helper --check` does not detect such lines.

## Verify a download

Each release has a build provenance attestation. It proves that the release workflow of this repository built the package, and it does not match a file that was replaced later. The check needs the [GitHub CLI](https://cli.github.com) 2.49 or newer, signed in to any account:

```sh
gh attestation verify ziti-desktop_*_amd64.deb --repo ArbiAlimansyah/ziti-desktop-linux
```

Releases before 0.5.0 have no attestation. The file `SHA256SUMS` of a release only shows a damaged download:

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

## Build from source

Requirements:

- Node.js 24 (see `.nvmrc`) and pnpm 10 (see `packageManager` in `package.json`)
- Rust with `rustup`, which installs the version of `rust-toolchain.toml`
- The Tauri system libraries, see the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/). The tray icon also needs `libayatana-appindicator3-dev`.

```sh
pnpm install --frozen-lockfile
pnpm check                          # lint, typecheck, frontend tests
(cd src-tauri && cargo test --features linux-helper)   # Rust tests, with the system service
scripts/dns-test/run.sh <file.deb>  # installed package in an Ubuntu container
pnpm tauri:dev                      # run against the local daemon
pnpm tauri build                    # .deb package
```

The package is written to `src-tauri/target/release/bundle/deb/`.

## Repository layout

| Path | Content |
|---|---|
| `app/` | Nuxt 4 frontend |
| `src-tauri/` | Tauri 2 backend in Rust: daemon socket client, tray, settings |
| `tests/` | Frontend tests |
| `src-tauri/helper/`, `src-tauri/packaging/` | System service of the `.deb` package |
| `scripts/` | End-to-end, package install and DNS tests |

## Contributing and security

See `CONTRIBUTING.md`. Report security problems as described in `SECURITY.md`.

## License

Apache-2.0, see `LICENSE`.
