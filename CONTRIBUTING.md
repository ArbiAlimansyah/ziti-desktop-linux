# Contributing

This file explains how to propose a change to ziti-desktop. The build setup is in `README.md`.

## Before you start

Open an issue for a larger change, so the approach is clear before you write code. Small fixes can go straight to a pull request. Report security problems as described in `SECURITY.md`, not in an issue.

## Pull requests

- Branch from `main` and keep one topic per pull request.
- Use [Conventional Commits](https://www.conventionalcommits.org) for commit titles, for example `fix(status): ...`.
- Add or update tests for changed behavior.
- Run the checks before you push:

  ```sh
  pnpm check
  cd src-tauri
  cargo fmt --check
  cargo clippy --locked --all-targets --features linux-helper -- -D warnings
  cargo test --locked --features linux-helper
  ```

  Without `--features linux-helper`, cargo skips the system service without a message. `rust-toolchain.toml` sets the Rust version; `rustup` installs it.

- Code, comments and commit messages are in English.

CI runs the same checks on every pull request. It also builds the `.deb` package, installs it on all supported Ubuntu releases and runs the end-to-end tests with two releases of `ziti-edge-tunnel`. Windows and macOS are not built or tested. Their code stays only because it makes it easier to merge changes from the original project.

## Releases

1. Set the version in `package.json`, `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` and `src-tauri/Cargo.lock`. `node scripts/check-version.mjs` compares them.
2. Add a line with the changes to `NOTICE.md`.
3. Merge to `main` and push the tag, for example `v1.2.3`.
4. The release workflow builds the packages, tests them and creates a draft release. Check the draft and publish it.

## License

By contributing, you agree that your contribution is licensed under Apache-2.0, the license of this repository.
