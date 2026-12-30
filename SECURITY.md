# Security policy

This file tells you how to report a security problem in ziti-desktop.

## Report a vulnerability

Do not open a public issue. Use the private report form of GitHub instead: [Report a vulnerability](https://github.com/ArbiAlimansyah/ziti-desktop-linux/security/advisories/new).

Include the version, the Ubuntu release, the steps to reproduce and the impact you expect. Arbi Alimansyah maintains this repository, confirms the report and keeps you informed until a fix is released.

## Scope

In scope:

- the desktop app, including its client for the `ziti-edge-tunnel` command socket,
- the system service `ziti-desktop-helper`,
- the `.deb` package and its install and remove scripts,
- the workflows that build the releases.

This is a modified copy of another project, see `NOTICE.md`. Report problems in unchanged code of the original here too. They are passed on to the original project.

Out of scope: `ziti-edge-tunnel` and the rest of OpenZiti. Report those to the [OpenZiti project](https://github.com/openziti/ziti/security).

## Supported versions

Only the latest release gets security fixes.
