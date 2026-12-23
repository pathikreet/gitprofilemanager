# Contributing to GitProfileManager

Thanks for helping improve `gpm`. Bug reports, documentation fixes, tests, and feature proposals are all welcome. Be respectful, assume good intent, and keep feedback focused on the work.

## Report a bug or suggest a feature

Check the [user guide](./docs/user-guide.md) and search [existing issues](https://github.com/pathikreet/gitprofilemanager/issues) before opening a new one. Add new information to an existing issue when possible.

- **Bug report:** Include your `gpm -v` output, macOS version, Mac architecture (Apple Silicon or Intel), and installation method. Describe the smallest set of steps that reproduces the problem, what you expected, and what actually happened.
- **Feature proposal:** Describe the problem, your use case, and any workaround you've tried. For larger changes or changes to CLI behavior, discuss the proposal in an issue before starting work.

Use made-up identities and disposable repositories in examples. Redact credentials, personal information, private paths, and private repository URLs from logs and screenshots. Do not attach your `gpm` state manifest or full Git configuration.

**Security concerns:** Do not publish vulnerability details in a public issue or pull request. Use GitHub's **Report a vulnerability** option on the repository's [Security tab](https://github.com/pathikreet/gitprofilemanager/security) if it is available. Otherwise, ask a maintainer for a private reporting channel without sharing the details publicly.

## Set up and test locally

Use an Apple Silicon or Intel Mac with Git, Rust 1.89 or later, Cargo, `rustfmt`, and Clippy. Fork the repository, clone your fork, and create a branch from `main`. The [Developer Guide](./docs/developer-guide.md#1-toolchain-and-build) has more setup details.

From the repository root, build and run the local checks:

```sh
cargo build --locked
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

The automated tests do not need a GitHub login or access to your Keychain. When testing the CLI manually, follow the [isolated setup walkthrough](./docs/developer-guide.md#2-run-an-isolated-local-session). Setting `--state-dir` alone is not enough to protect your real Git configuration.

## Open a pull request

1. Keep the change focused and use descriptive commit messages. Add a regression test for behavior you change or fix, and update the [user guide](./docs/user-guide.md) if the change affects how people use `gpm`.
2. Push your branch to your fork and open a pull request against `main`. Explain what changed and why, and link any related issue.
3. List the checks you ran, the macOS version and architecture you used for manual testing, and anything you could not verify. For changes to Git configuration or credential handling, explain how you tested without modifying real user settings or exposing credentials.

This repository does not currently include a license file. Confirm contribution and reuse terms with a maintainer before submitting code or redistributing it.
