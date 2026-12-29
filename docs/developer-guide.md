# GitProfileManager Developer Guide

This guide explains how to work on `gpm` without touching your real Git configuration. The [technical specification](../spec.md) defines product behavior; the [README](../README.md) is the user-facing quick start.

## 1. Toolchain and build

- The macOS release supports Apple Silicon (`aarch64-apple-darwin`) and Intel (`x86_64-apple-darwin`). Run development tests with the native Rust toolchain.
- Install Git, Rust, Cargo, `rustfmt`, and Clippy. The Homebrew `rust` formula works for native development; `rustup` is not required. The minimum compiler version declared in [Cargo.toml](../Cargo.toml) is Rust 1.89. Keep that minimum in mind when using newer standard-library APIs.
- The Cargo package is `gitprofilemanager`, but the installed command and executable are **`gpm`**. Keep the public name consistent in CLI help, tests, and docs.
- `gh`, Git Credential Manager, and Keychain integration are runtime choices. They are not required to compile or run the automated tests.

```sh
rustc --version --verbose
cargo --version
cargo fetch --locked
cargo build --locked
./target/debug/gpm --help
```

Keep [Cargo.lock](../Cargo.lock) under version control and use `--locked` for routine tests and release builds. The first dependency fetch needs network access. Once dependencies are cached, `cargo test --locked --offline` runs the automated suite without using the Cargo registry. None of the Cargo caches belong in the application's state directory.

## 2. Run an isolated local session

A binary in `target/debug` or `target/release` is not in a stable user-owned `bin` directory, so provide `--state-dir` or `GITPROFILEMANAGER_STATE_DIR`. Setting only the state directory does **not** isolate Git: `gpm` would still use your real global config unless you also point Git to a test home and global file.

Run this from the workspace root after building. The subshell keeps the environment overrides out of your normal terminal session:

```sh
(
  sandbox=$(mktemp -d /private/tmp/gpm-dev.XXXXXXXX) || exit 1
  export HOME="$sandbox"
  export XDG_CONFIG_HOME="$sandbox/xdg"
  export GIT_CONFIG_GLOBAL="$sandbox/.gitconfig"
  export GIT_CONFIG_NOSYSTEM=1
  export GITPROFILEMANAGER_STATE_DIR="$sandbox/state"
  unset GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE

  ./target/debug/gpm setup --preview
  printf 'Isolated test home: %s\n' "$sandbox"
)
```

For an interactive smoke test, add the following commands **inside that subshell** after the preview. In the wizard, choose `~/Projects/Company Code` as the folder, enter made-up author details, and keep both Git and GitHub CLI sign-in unchanged. Review and apply. To test multiple profiles in one revision, choose **Open advanced setup** at the review step and add another profile before applying. The temporary home does not isolate your macOS Keychain; do not approve login, dependency installation, remote verification, or repository cleanup during this test.

```sh
./target/debug/gpm setup
git init -q "$HOME/Projects/Company Code/sample"
./target/debug/gpm list
./target/debug/gpm check "$HOME/Projects/Company Code/sample"
git -C "$HOME/Projects/Company Code/sample" config --show-origin --get user.email
./target/debug/gpm nuke --preview
```

To exercise reconciliation, start a separate sandbox with a sample global config and a relative include. Compare the effective identity inside and outside the work root after approving each scope option. For a removal smoke test, run `gpm remove work` **using the built executable inside the same subshell**, decline optional repository cleanup, and verify that the sample checkout still exists. Keep or remove the explicitly printed temporary directory when you are done; it is separate from application state on your real account.

## 3. Source layout and responsibilities

| Area | Responsibility |
| --- | --- |
| [main.rs](../src/main.rs) | Clap declarations, top-level dispatch, exit codes, and the hidden Git credential-helper entry point. |
| [app.rs](../src/app.rs) | Command orchestration: inspect, dispatch, commit, and report. |
| [setup.rs](../src/setup.rs) | Tree structure, in-memory profile drafts, required route steps, and combined review. |
| [getting_started.rs](../src/setup/getting_started.rs) | Getting Started wizard for users with no saved profiles; uses the same draft and approval path as the editing tree. |
| [ui.rs](../src/ui.rs) | Shared Ratatui views and terminal lifecycle, keyboard navigation, and the equivalent plain reports and prompts. |
| [profiles.rs](../src/profiles.rs) | Profile, route, identity, and account data; validation; rendering of manager-owned Git config. |
| [state.rs](../src/state.rs) | Manifest, protected baseline, history retention, transaction planning, recovery, and rollback. |
| [auth.rs](../src/auth.rs) | Provider setup, Keychain-backed `gh` verification, and Git credential protocol handling. |
| [repositories.rs](../src/repositories.rs) | Eligibility checks, approvals, and the macOS Trash adapter. |
| [common/](../src/common/) | Reusable paths, file snapshots and atomic writes, subprocess handling, Git config quoting and queries, and terminal prompts. |
| [tests/](../tests/) | Black-box CLI and credential-helper tests. State tests also live next to their implementation in [state.rs](../src/state.rs). |

Put reusable I/O and platform primitives in [common/](../src/common/), and leave profile, authentication, and rollback policy with its domain module. Use a typed enum for a closed set of behaviors (for example, credential methods). Introduce a trait when implementations actually need interchangeable behavior; do not add wrappers just to mimic method overloading.

Ratatui and Crossterm preserve the native binary and Rust minimum while giving commands control of adaptive layouts and render tests. Keep approval and transaction logic shared between the full-screen and plain interfaces. Use the normal terminal for subprocesses with their own prompts or progress (for example Git, Homebrew, and `sudo`). The credential-helper protocol bypasses the UI entirely.

## 4. Git configuration and account routing

`Paths` selects the global entry point from `GIT_CONFIG_GLOBAL` or `~/.gitconfig`. Git itself still resolves its normal config sources, including the XDG global file when applicable. The manager does not overwrite that separate file. A profile holds one or more directory routes; a route has one author identity and provider accounts keyed by hostname.

During reconciliation, Git parses direct config keys with include expansion disabled. For existing `gitdir:` and `gitdir/i:` rules, the keep-in-place choice places the management comment above the original settings and appends generated routes below them. This preserves the original settings and the order and location of relative includes. A previously globally included archive can be moved back through the same review flow. The archive alternative keeps the original bytes in a sibling file, included globally or under work routes according to the user's approval. Work-only scope can change effective settings. Generated configs are siblings of the global entry point: `~/.gitconfig-<profileName>` for the primary identity and `~/.gitconfig-<profileName>.<identityName>` for custom identities. Directories with the same identity share compatible per-host accounts; conflicting accounts for the same host use `.route.<index>` files. Older unnamed alternative identities use `.identity.<index>` files until assigned custom names. Unmanaged and repository-local settings are not edited.

Adoption records an exact directory rule, its target, and its directly defined author without importing existing authentication settings as `gpm` provider accounts. It inspects the protected original entry point, including when a previous revision archived it globally. An active adopted route retains the original rule and target. A borrowed target is never a write destination; managed changes use a separate overlay. With explicit approval, an in-place target instead renders a managed section after the protected original bytes and removes any previous overlay. The transaction verifies the source and restores the original bytes and permissions on removal or rollback to before ownership. Installer migration rebinds only the generated helpers in the managed section.

Removed adopted roots are retained in state so rendering can suppress their original rules while preserving the protected snapshot for rollback. If the global file already has the top-level comment and neither routing nor target bytes change, adoption still creates a metadata revision and checks the global and target files at commit.

**Profile first, global as fallback** is the [Git profile precedence decision](./adr/0002-profile-first-git-configuration.md). With **Prioritise profile settings** enabled, the transaction verifies ownership and moves the existing direct `includeIf` rules to the end of the revision's user config, preserving their relative order and path strings. It never rewrites the protected baseline or puts generated rules inside the user config layer. This applies to the whole profile: later scalar values win, and a managed host's `helper = ""` resets the earlier helpers that match that host. Unspecified global settings remain available. Native multi-valued behavior and repository-local and command-line overrides still apply.

An in-place route renders its own managed author and HTTPS settings together in its existing config file. Do not generate credential-only files for it. An approved update consolidates tracked legacy credential overlays into the in-place source; clone, installer rebinding, and rollback still recognize such overlays in saved revisions. Borrowed configs keep their non-writing overlay contract. **Keep current include order** disables automatic moves without undoing previous ones; rollback restores a prior order.

Setup migrates old `.gitconfig.gitprofilemanager.d/` files within the approved, recoverable transaction. Use `gpm setup --migrate --preview` to review migration of all saved profiles, then `gpm setup --migrate` to approve without opening the wizard or re-enrolling provider accounts. This mode verifies saved files, reuses the ordinary edit/commit path, and produces no revision when already current. Old revisions remain usable for clone and rollback. A legacy work-only archive named `.gitconfig-work` moves to `.gitconfig.gitprofilemanager-original-work` to avoid colliding with the new work profile file. Existing unmanaged destination files block the plan rather than being overwritten.

Before operations that change configuration or clone a repository, check the saved revision for drift and run reconciliation as a separate review. Read-only diagnostics direct users to the preview; recovery continues an already approved transaction. Git parses saved and live config without expanding includes. Global edits kept in place go into the revision-local user layer. Moving removes the selected direct global keys or restores the previous settings in a profile source. General profile defaults use a generated `.gitconfig.gitprofilemanager-settings-<profile>` sibling, loaded before the generated route files. Author and managed account changes use the route model; the initial branch retains its per-profile representation. Borrowed files are never write destinations.

Recheck the captured file images during planning and approval. Do not silently relocate include rules, reinterpret unsupported credential helpers, or broaden the allowed write set to unrelated files. Test mixed keep/move choices, verify the resulting Git settings inside and outside the target, and check that rollback preserves the protected baseline. Use a fresh `git init` to verify initial-branch behavior.

Git evaluates `includeIf` against the repository's **Git directory**, not just the shell's working directory. Render broad rules before narrower ones. Subroots of the same profile inherit broader credential routes unless overridden; overlapping roots from different profiles are rejected. Worktree and symlink layouts are not interchangeable with ordinary checkouts; verify the actual Git directory instead of inferring it from a checkout path.

For a first HTTPS clone, `gpm clone` selects the destination route, requires a managed account for the URL's host, and includes the applicable route files for that Git process only. When changing routing code, exercise the result with native `git` and verify the winning config after Git applies its own include and override rules.

## 5. Manifest, transaction, and rollback invariants

State defaults to `~/Library/Application Support/GitProfileManager` for installed binaries. The shell installer runs `gpm state` before replacing a binary. A single history at the default is reused automatically; non-default or ambiguous histories require a choice. `gpm state` validates the existing manifest and records the chosen path in the per-user `~/.gitprofilemanager-state-dir` file (`0600`). The GUI requires a saved choice or unambiguous default. An explicit state override on other commands bypasses discovery without changing the saved choice.

The state directory uses mode `0700`; `manifest.json` uses `0600`. The JSON manifest records the schema and global entry point, protected first-touch snapshots, retained revisions, pending changes, and size ledger. It contains copies of managed Git config, which **can include secrets from existing files**. Never share it, add it to version control, or print raw snapshot contents.

Both installers install to `~/.local/bin/gpm` and require `gpm add-to-path --yes` unless the shell installer already sees the directory on PATH. The `.pkg` welcome screen discloses the change; its [postinstall hook](../scripts/pkg-scripts/postinstall) validates the target account and runs the shared editor as that account, never as root. The GUI selects the default zsh or Bash login startup file without sourcing it. The startup block doesn't duplicate or reorder PATH entries and can replace an unchanged old launcher block. Other binaries are still considered for state discovery, not binary selection.

Both installers disclose and invoke `migrate-install` using the new absolute executable path. The migration matches generated helpers against saved account definitions before replacing just their executable reference. A changed live file blocks the journaled Git transaction. After the transaction, an existing private `gh` symlink is retargeted atomically; rerun the migration if that separate step fails. A rollback to a managed revision uses the invoking executable for its generated helpers without rewriting historical snapshots.

A configuration operation follows this sequence:

1. Render desired file and directory images, compare with the current revision, and capture first-touch state. Construct and show the plan without writing configuration.
2. Obtain approval. Under the state lock, re-read the manifest and check that affected paths still match the approved preview.
3. Persist the pending journal through a staged manifest and atomic replacement before applying Git changes.
4. Create required directories and config files before replacing the entry point; remove obsolete files and eligible empty directories afterward. Each file replacement is atomic, but the multi-file transaction is recoverable rather than globally atomic.
5. Clear the journal, persist the completed revision, and verify the applied files. A no-op plan creates no additional revision.

The state lock guard explicitly unlocks when the operation leaves scope. Closing the parent descriptor alone can leave a macOS file lock held until a forked child closes its inherited copy on exec.

Keep the combined persisted and staged state strictly below **100,000,000 bytes**. The ledger records serialized revision sizes and the actual manifest size. Prune oldest eligible revisions first while protecting the baseline and the current transaction. The write must reserve room to finalize; if protected data cannot fit, refuse the configuration change. Schema versions and user-visible revision numbers are separate: the current implementation refuses unknown schemas rather than guessing how to restore them.

`gpm recover --preview` inspects a pending transaction. Recovery resumes an approved change only when every affected path still matches its recorded before or after image. If the user made a conflicting edit, explain the conflict rather than overwriting it. `gpm nuke --preview` and `gpm rollback --initial --preview` both preview restoration of the protected baseline independently of retained history. They share the same rollback implementation. Rollback does not remove nonempty project directories, uninstall tools, revoke credentials, or restore repositories moved to Trash.

## 6. Credential and repository safety boundaries

- **Git author identity is not authentication.** `gpm check` shows effective author settings and origins separately from HTTPS account matching. An explicit `--network` check can verify origin read access; it does not prove which account accessed a public repository.
- **Pin the GitHub account, not the active shell account.** The Git helper validates the credential request and the account's Keychain-backed `gh` login, then asks `gh` for that specific host and username. It does not switch the active `gh` account. Environment token overrides prevent verification; the helper fails closed rather than using a different identity.

- **Scope the GitHub CLI process, not the shell's account.** [The GitHub CLI integration](../src/gh_cli.rs) installs a symlink in the private state directory after shell activation is approved. [Shell setup](../src/common/shell.rs) appends an idempotent PATH block. The [sourced setup entry point](../scripts/setup-shell.sh) keeps the interactive setup output separate from the activation path and sources only the approved startup file in the caller's shell. The launcher and managed GitHub credential helpers use the local config when it contains a login; first-time `gh auth login` in an opted-in profile explicitly targets its local config. A profile with any local account does not fall back per host.
- **Journal the move, not the account file.** Setup can rename a standalone global `gh` directory into a private profile directory after approval. Recheck the source metadata before writing, refuse destination collisions, and use the directory identity to recognize an already completed rename during recovery. Don't put `gh` YAML or login data in the manifest. Git rollback intentionally does not reverse this account move.
- **Do not persist or log tokens.** The transient credential goes only to Git's helper protocol output, not the manifest, command arguments, or normal diagnostics. The managed `gh` helper does not implement credential storage or revocation; those remain with `gh`. Plain Git delegates to the selected installed helper.
- **Keep external effects explicit.** Dependency installation is separately approved and missing Keychain logins are guided, not automated through an unsafe plaintext fallback. Repository removal is separate from removing a profile: review exact targets, verify eligible HTTPS refs, require both confirmations, and re-check targets before using macOS Trash. Do not replace these checks with recursive deletion, a noninteractive override, or a branch-name check alone.

## 7. Tests and release checks

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
./target/release/gpm --version
file ./target/release/gpm
```

Expect a native build to have one Mach-O slice for the current host; the packaged binary combines `arm64` and `x86_64`. The tests use temporary directories, real local Git commands, and a fake `gh` executable for credentials. They do not require a GitHub login or real Keychain access. Use narrower selectors while iterating:

| Change area | Focused test | What to add when behavior changes |
| --- | --- | --- |
| Transactions and retention | `cargo test --locked state::tests` | Compile-time-independent filesystem cases: conflict or interruption, baseline restoration, an exact size boundary, or the effective Git config before and after a change. |
| CLI and diagnostics | `cargo test --locked --test cli` | Command names and output meaningful to users, no-write previews, and sensitive values kept out of diagnostics. |
| Credential helper | `cargo test --locked --test credentials` | Correct host and username under concurrent requests, rejection of mismatches or overrides, and no dependency on real credentials. |

The automated checks do not prove live OAuth enrollment, provider permissions, or actual macOS Trash moves. Treat those as separate manual validation on Apple Silicon using test accounts, a disposable HTTPS repository, and explicit approval. Record whether each test used a real provider, a fake helper, or no network so results are not overstated.

### Package and publish a release

New installers must follow the [per-user installation ADR](adr/0001-per-user-installation.md) for binary placement, state reuse, and required `PATH` setup.

#### Publish the portable ZIP (default)

Use a macOS build machine with Xcode Command Line Tools and both Rust target libraries. For cross-target packaging, use rustup if the native toolchain only provides the host target.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
sh scripts/package-release.sh v0.1.0
cd dist
shasum -a 256 -c gpm-v0.1.0-universal-apple-darwin.zip.sha256
unzip -l gpm-v0.1.0-universal-apple-darwin.zip
```

Use the version in [Cargo.toml](../Cargo.toml). The packaging script rejects a nonmatching tag, builds both locked targets, and combines them with `lipo`. The ZIP contains only `gpm`. Test it from a fresh user-owned `bin` against an isolated home without Cargo on `PATH`.

The [GitHub release workflow](../.github/workflows/release.yml) runs native tests on both architectures for PRs targeting `main` and pushes to `main`. Require the PR checks before merging. Publishing runs only for a push to `main` whose tip is a merged PR's resulting commit or whose tip commit message contains `[release]`. A PR merge that also contains the marker still triggers just one release.

To skip publishing after merging, add `[skip-ci]` to the resulting commit message on `main`. This skips the release even if the message also contains `[release]`. Tests still run on the pull request and after the merge.

Tags use `vMAJOR.MINOR.PATCH`. After both test jobs pass on a release commit, Actions validates the version updates and reserves the next patch in the series defined by [Cargo.toml](../Cargo.toml). If a newer commit in that series already has a reservation, the older run skips packaging and publishing rather than giving older code a higher version. A retry that has not been superseded reuses its reserved tag. Publication still requires successful packaging.

The release job starts with a shallow checkout pinned to the event commit. Version preparation fetches only `main` history for the ancestry check and tags in the current release series for patch allocation. It does not switch the checkout to the latest `main` tip or fetch unrelated branches.

For an explicit release, an authorized maintainer can push to protected `main` with a tip commit message such as `Fix installer edge case [release]`. Actions creates the tag; a tag push by itself does not trigger this workflow. The marker is not an authorization check: keep direct writes to `main` restricted. Use GitHub tag rules to protect the `v*` namespace from unauthorized creation or changes, including attempts to run a historical workflow from an older commit. Allow the release automation to create its tags.

The [version preparation script](../scripts/prepare-release.sh) sets the binary version to the exact tag in the runner's manifest and lockfile without changing dependencies or committing anything back to `main`. To reproduce a release made by this workflow, run `sh scripts/prepare-release.sh v0.1.5` from a disposable checkout of that tag, then run `sh scripts/package-release.sh v0.1.5`. The test and package jobs cache Cargo downloads by runner OS, architecture, and the original lockfile, not the compiled output.

Leave `PUBLISH_SIGNED_MACOS_PKG` unset or `false` for the default universal ZIP and its SHA-256 checksum. No Apple account or signing secrets are needed. The workflow does not publish to Homebrew.

#### Enable the signed `.pkg` later

1. Create an Apple Account, enable two-factor authentication, and enroll in the paid Apple Developer Program. Record the Apple Account email and Developer Team ID.
2. Create certificate signing requests on a trusted Mac using Keychain Access. In the Apple Developer portal, request **Developer ID Application** for `gpm` and **Developer ID Installer** for the `.pkg`. Import both certificates into the Keychain where their private keys were generated. Export both identities (including their private keys) together into a password-protected `.p12`. Generate an **app-specific password** in the Apple Account's sign-in settings for notarization.
3. Under **GitHub repository → Settings → Secrets and variables → Actions → Secrets**, add:
   - `APPLE_CERTIFICATES_P12_BASE64`: the `.p12` encoded as a single line of Base64.
   - `APPLE_CERTIFICATES_PASSWORD`: the `.p12` export password.
   - `APPLE_APPLICATION_IDENTITY` and `APPLE_INSTALLER_IDENTITY`: the exact Keychain identity names for the two Developer ID certificates.
   - `APPLE_ID`, `APPLE_APP_PASSWORD`, and `APPLE_TEAM_ID`: the Apple Account email, app-specific password (not the Apple Account password), and Developer Team ID.

4. Under **Actions → Variables**, add the repository variable `PUBLISH_SIGNED_MACOS_PKG` with value `true`. This applies to subsequent automatic and manual releases; changing the variable does not modify existing GitHub releases.

Keep the `.p12`, its password, and the app-specific password out of the repository and logs. The signed workflow uses a temporary keychain, signs the binary and `.pkg`, submits the `.zip` and `.pkg` to Apple, and staples the accepted ticket to the `.pkg` before generating both checksums. Missing secrets, signing failures, or notarization failures stop publication; opting in never falls back to the unsigned ZIP.

To try the signed path locally, keep the identities in an unlocked Keychain, set `APPLE_APPLICATION_IDENTITY`, `APPLE_INSTALLER_IDENTITY`, `APPLE_ID`, `APPLE_APP_PASSWORD`, and `APPLE_TEAM_ID`, and run `sh scripts/package-release.sh --signed v0.1.0` with the matching tag. Verify both checksums in `dist`. `installer -dominfo -pkg <file>` should list only `CurrentUserHomeDirectory`. On a disposable Mac or VM, confirm the GUI discloses PATH setup and a new login shell finds `~/.local/bin/gpm` without any manual activation. Check `type -a gpm` after sourcing the startup file twice. Verify that only the target account is affected and that the GUI reports failure if it cannot safely update PATH.

## 8. Extending the tool and troubleshooting

- **New command:** Declare the CLI arguments in [main.rs](../src/main.rs) and route the workflow in [app.rs](../src/app.rs). Reuse terminal prompts, subprocess wrappers, and state plans. Keep inspection read-only and mutating commands reviewable.
- **New credential method:** Extend the typed method model and its renderer in [profiles.rs](../src/profiles.rs), then add setup and verification behavior in [auth.rs](../src/auth.rs). Test the selected account with fixture processes; do not rely on active-account switching, plaintext token storage, or host-only matching.
- **Change to persisted state:** Evaluate backwards compatibility explicitly. Do not bump the schema without either retaining support for older state or adding a safe, tested migration; in either case, verify that the original baseline still rolls back.
- **Platform portability:** Keep OS-specific file permissions, paths, credential storage, and Trash behavior behind their existing boundaries. Windows and Linux remain out of scope until their behavior is implemented and verified.

| Symptom | First check |
| --- | --- |
| Build works but the executable says it needs a state directory | Pass `--state-dir` or set `GITPROFILEMANAGER_STATE_DIR`. Verify the location is user-owned and an existing state directory has mode `0700`. |
| The profile is not selected | Use `gpm check <repository>` and `git -C <repository> rev-parse --absolute-git-dir`. Check the directory rule, include ordering, and repository-local overrides separately. |
| `gh` credentials are rejected | Check for token environment overrides, the correct hostname and username, and a Keychain-backed login. Do not paste token values into issue reports. |
| A managed file changed outside `gpm` | Inspect the conflict and keep the external edit. Do not bypass the drift check, delete the manifest, or retry writes blindly. |
| Setup was interrupted | Use `gpm recover --preview` to review the saved plan. Finish recovery before attempting another setup or rollback. |

When changing behavior, update the matching [specification](../spec.md) and [README](../README.md) sections and add a focused regression test. Keep generated binaries, temporary test homes, and state snapshots out of source control.
