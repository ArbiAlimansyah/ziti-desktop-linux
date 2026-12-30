# Origin of this repository

This is a modified copy of [ziti-desktop](https://github.com/chronolite-technologies/ziti-desktop) by Chronolite Technologies, based on version 0.2.0 and published under the Apache License 2.0, see `LICENSE`.

The original work is copyright of Chronolite Technologies and its contributors. Its full history is in the [original repository](https://github.com/chronolite-technologies/ziti-desktop/commits/64f33c1). The history of this repository starts with version 0.4.0 of the modified copy.

Changes to the original:

- 0.3.0: identities can be added by controller URL, for registered and new accounts, with an optional prefill from `enrollment.json`.
- 0.3.1: identities are not listed on tunnel versions that crash on it.
- 0.4.0: system service `ziti-desktop-helper` for name resolution and socket access, DNS check, sign-in card, packages built on Ubuntu 22.04.
- 0.5.0: the app starts for all users at login, warning when the controller is not reachable, desktop notification when names bypass the tunnel, report for the help desk, restart after an update of the package, fixes for sign-in, MFA and pause. Releases contain only `.deb` packages, with a build provenance attestation.

The application identifier `tech.chronolite.zitidesktop` is kept from the original for compatibility: it names the directory with the settings of each user.

It is maintained by Arbi Alimansyah and not affiliated with Chronolite Technologies or the OpenZiti project.
