# GitProfileManager Technical Specification

**Version:** 3.0 (requirements draft)  
**First release:** Apple Silicon and Intel macOS (`arm64` and `x86_64`), with zsh as the default shell for interactive validation  
**Deliverable:** `gpm`, a Rust CLI with an interactive terminal UI (TUI) for setup, reconciliation, and other operations that require confirmation

This specification consolidates the original multi-profile Git and GitHub CLI setup with the product requirements. Finalize the open decisions and validate the integration assumptions before starting implementation.

## 1. Scope and defaults

**Getting Started offers to adopt existing directory profiles first. A newly created profile defaults to `work`. Existing Git settings are preserved unless the user explicitly approves changes.**

- Support `work`, `personal`, and user-named profiles. Users may add or remove profiles after initial setup.
- A profile can have multiple Git author identities and multiple provider accounts, including more than one account or identity on the same host.
- After setup, users continue to run their existing `git` and `gh` commands. The manager is not required as the entry point for routine Git operations.
- Design path resolution and platform integrations so Windows and Linux can be added later. Do not claim support for those systems or Intel macOS in the first release.

## 2. Profiles, identities, and account selection

**Git author identity and authentication are independent.** An identity supplies `user.name` and `user.email`. A provider account is keyed by provider, hostname, and account name, and has a credential method. The manager assigns identities and accounts through profile rules; it must not infer the authentication account from an author email.

For example, `work` can use GitHub.com and a GitHub Enterprise Server (GHES), or GHES and Bitbucket. An identity can be shared across routes, or a narrower route can have its own author name and email. GitHub CLI (`gh`) manages its own API authentication separately; it does not select Git's commit author.

### Directory-based default

Use Git `includeIf "gitdir:…/"` rules with trailing slashes to select the profile from a repository's Git directory. A matched profile supplies its Git identity and the applicable credential configuration for the remote host. The remote URL is used within that profile to match credentials; it is not an alternative to directory-based profile selection in v1.

| Directory layout | Example | Behavior |
| --- | --- | --- |
| One root per profile | `~/work/`, optionally `~/personal/` | A single work root can map distinct remote hosts to distinct accounts. |
| Subroots for exceptions | `~/work/client-a/`, `~/work/client-b/` | Narrower rules can select different identities or accounts for the same host. Load broad rules before exceptions; verify both effective identity and helper resolution. |
| Register an existing directory | `~/projects/client-a/` | Enroll a directory in place without moving repositories. Show how broad the matching rule is before applying it. |

For an unregistered directory, offer to create a subroot, register the directory in place, or leave it unmanaged. Outside registered roots, preserve normal Git behavior rather than silently selecting `work`. If the effective route is ambiguous, ask for a narrower directory mapping or leave it unmanaged. Defer alternate profile selectors to a later phase.

`gitdir:` evaluates the repository's Git directory, not simply the shell's working directory. Linked worktrees, Git directories outside the checkout, and symlinked paths must be verified before the tool claims to route them correctly. When native Git cannot reliably select a destination profile during the first private clone, offer a profile-aware clone that applies the resolved configuration for that command only. Do not rewrite global config or expose credentials on the command line to perform the clone.

#### Generated `includeIf` example

The tool generates rules like these from the approved directories and config paths. This example shows both profiles; setup generates the personal rule only if the user opts in. It does not replace existing settings without the reconciliation process below.

```ini
[includeIf "gitdir:~/personal/"]
    path = ~/.gitconfig-personal

[includeIf "gitdir:~/work/"]
    path = ~/.gitconfig-work
```

### Git configuration precedence

For single-valued settings such as `user.email`, the usual highest-to-lowest order is command-line overrides, enabled worktree config, repository-local config, global config, and system config. With the default global paths, Git reads the XDG global file before `~/.gitconfig`. Includes are evaluated where they appear. Credential helpers are multi-valued: their order and any empty reset entries matter, so a scalar precedence check is not sufficient.

 
## 3. Authentication

### Recommended: HTTPS with `gh` and macOS Keychain

- Recommend `gh` for GitHub.com and GHES where supported. Reuse an existing installation. If `gh` is missing and the user selects it, show the supported installation method and install it after approval. Do not silently install a package manager.
- Use the provider's existing OAuth flow through `gh`, with macOS Keychain for storage. Do not implement OAuth or copy tokens into manager state. Do not use insecure storage or silently fall back to plaintext. If the manager cannot guarantee the selected login flow will meet its Keychain and Git-config preservation requirements, don't run it unattended.
- Use `gh` as a Git HTTPS credential helper only where its account selection is verified. For multiple accounts on the same host, Git operations in simultaneous terminals must not depend on which shell last switched the shared `gh` account. Use a compatible account-aware helper for Git when `gh` routing cannot provide that isolation.

- `includeIf` does not switch the active `gh` API account. Setup detects an existing global `gh` config and defaults to leaving it untouched. Offer an approved, recoverable move into a profile without overwriting existing account files, or let users set up a separate login alongside global. After one-time PATH activation, ordinary `gh` selects the local configuration from the current directory when a profile has a login, otherwise it preserves global behavior. Do not overwrite the installed GitHub CLI, merge accounts by hostname, or install a shared account-switching hook. Git rollback does not move GitHub CLI account data back to global.
- Detect relevant credential environment overrides, such as `GH_TOKEN` or `GH_ENTERPRISE_TOKEN`, without displaying their values. Warn when an override prevents verifying the selected account.

#### `gh` login and generated HTTPS configuration examples

After resolving or installing `gh`, the tool checks for a suitable existing login. If login is needed and the user approves, guide them through the supported flow for that account and verify the result before configuring the helper. The original commands below show three accounts for illustration; setup uses only the selected accounts and hostnames.

```bash
# 1. Personal account on github.com
gh auth login --hostname github.com --git-protocol https

# 2. Work Cloud account on github.com (adds second user under same host)
gh auth login --hostname github.com --git-protocol https

# 3. Work Enterprise account on GitHub Enterprise Server
gh auth login --hostname github.example.com --git-protocol https

# Verify all accounts are registered
gh auth status
```

The tool generates helper settings like these only for routes where account selection is verified. It uses the actual `gh` executable path, selected accounts and hosts, and configured identity rather than copying the example values. The empty `helper` entry resets earlier applicable helpers for that credential context; the preview must show the effect rather than removing entries from the user's existing config.

**`~/.gitconfig-personal`:**

```ini
[user]
    name = Personal Name
    email = personal@example.com

[credential "https://github.com"]
    helper =
    helper = !/opt/homebrew/bin/gh auth git-credential
```

**`~/.gitconfig-work`:**

```ini
[user]
    name = Work Name
    email = work@example.com

[credential "https://github.example.com"]
    helper =
    helper = !/opt/homebrew/bin/gh auth git-credential

[credential "https://github.com"]
    helper =
    helper = !/opt/homebrew/bin/gh auth git-credential
```

### Plain Git and existing authentication

- If the user declines `gh`, continue with plain `git` and a compatible credential helper. Git itself does not provide generic OAuth login. For GitHub, GHES, Bitbucket, or another supported provider, use an existing provider-compatible OAuth helper where available. Otherwise, explain the provider's supported token flow and offer secure storage via macOS Keychain, for example through `osxkeychain`.
- Verify that the helper distinguishes the intended accounts. Where needed and supported, scope credentials by URL path and username. The mere presence of a Keychain entry does not prove correct account routing.
- Preserve existing SSH aliases, keys, remote URLs, and settings unless the user approves an in-scope change. Automated SSH provisioning, key uploads, and SSH alias rewrites are not requirements for the first release.
- Report existing incompatible helpers, plaintext credential sources, or authentication overrides without exposing their contents. Do not delete, revoke, or migrate credentials silently.

#### Generated `osxkeychain` fallback example

When `osxkeychain` is selected, the tool generates these settings in manager-owned config scoped to the approved profiles, not by editing the original global file. These examples show path-aware credential matching and per-host account names. Add those settings only where the selected credential route needs them and verify that the effective helper resolves the intended account.

```ini
[credential]
    helper = osxkeychain
    useHttpPath = true
```

**`~/.gitconfig-personal`:**

```ini
[user]
    name = Personal Name
    email = personal@example.com

[credential "https://github.com"]
    username = PERSONAL_USERNAME
```

**`~/.gitconfig-work`:**

```ini
[user]
    name = Work Name
    email = work@example.com

[credential "https://github.example.com"]
    username = WORK_ENT_USERNAME

[credential "https://github.com"]
    username = WORK_CLOUD_USERNAME
```

 
## 4. Setup and reconciliation TUI

When no profiles are saved, guide the user through five steps: adopt existing directory rules or use the current global author as a starting point; confirm the folders, commit identity, and optional Git HTTPS account; preserve existing Git settings and choose precedence; optionally configure GitHub CLI; then review and apply. Users can go back without losing staged choices. Offer the navigable setup tree from review for additional profiles or folders, and open it directly when profiles are already saved. Review all completed profiles together and apply them as one revision only after approval. Canceling discards the draft without changing Git config.

Use a shared, keyboard-operable TUI for user-facing command results, previews, and approvals, with visible selection and status that do not rely on color. Provide a line-oriented alternative with the same draft, review, and approval behavior. Previews never require approval or modify state, and run without interaction when output is redirected. Restore the terminal before launching external interactive processes, on cancellation, and on exit. Keep help, version, and the credential-helper protocol as plain CLI output.

When adding a directory to an existing profile, display its existing author identities and offer reuse. Otherwise require a custom identity name, validate its filename-safe syntax, and reject names already used within that profile. Use `~/.gitconfig-<profileName>` for the primary identity and `~/.gitconfig-<profileName>.<identityName>` for alternatives. Directories sharing an identity can share compatible host-specific credentials in one file; conflicting accounts or helpers for the same host require directory-specific files. Review the shared accounts for all affected directories. Preserve broad-before-narrow include order.

**Restructure existing Git configuration without rewriting its settings.** The manager may move an existing config file intact and replace its entry point with a manager-owned routing file. For example, it may move `~/.gitconfig` to `~/.gitconfig.gitprofilemanager-original-work` and create a new `~/.gitconfig` containing the appropriate `includeIf` rule. Reserve `~/.gitconfig-work` for generated work identity settings. Migrate legacy generated files and colliding work archives only through an approved recoverable transaction, retaining original snapshots and rollback support. Do not edit values or reorder entries in the original file, overwrite an existing destination, or edit repository-local config as part of reconciliation. Put new manager-owned settings in separate files.

When Git detects direct `gitdir:` or `gitdir/i:` conditional includes, recommend keeping the original settings in the global file. Put the management comment at the top and append generated routing rules after the existing settings. Offer adoption for unambiguous exact `gitdir:` directory rules with a directly defined author, regardless of the initial setup profile or current directory. Adoption manages the route without changing include order, re-entering the author or directory, or enrolling credentials. Offer in-place ownership with explicit approval for a regular user-owned target with a single direct global reference and no group or other write permission. Preserve its original bytes and permissions and append a managed section for new settings. On removal or rollback to before ownership, restore the original target. For a borrowed target, use a separate overlay and do not modify the source. Existing borrowed profiles require explicit approval to take ownership. If neither routing nor config bytes change, adoption writes only profile state. Offer adoption and in-place reconciliation for a previously globally included archive through the same review and rollback flow. Do not promote a work-only archive through adoption: that would change which settings apply outside work. Keep unsupported and declined rules intact. Check that moves don't unintentionally alter relative includes, include order, or precedence across Git's config sources.

**Explicit profile precedence exception:** With **Prioritise profile settings** approved, move the verified, existing directory includes after global defaults in the live global entry point, without changing the protected original. Keep author and HTTPS routing in the same in-place config file and retain global defaults as a fallback. See [ADR 0002](./docs/adr/0002-profile-first-git-configuration.md).

Keep legacy profile files usable until an approved setup or migration. Provide `gpm setup --migrate [--preview]` to migrate all profiles from the existing state directory without the setup tree or credential enrollment. When a command finds drift in tracked Git configuration, offer reconciliation before configuration writes or profile-aware cloning. Read-only diagnostics point to review without prompting; recovery handles already approved transactions separately. Adopt compatible new directory rules without editing borrowed targets.

For compatible edits, offer **Keep as-is** by default or **Move to profile** when the change can be safely relocated. Explain the effect of keeping the current scope in one short message: global settings can affect other repos, credential helpers can select an unintended account, and shared configs affect all matching directories. Explain why an edit cannot move rather than presenting a nonworking option. Do not infer managed accounts from global helpers or display setting values in drift review. Reconciliation requires an approved plan and a drift recheck, never edits borrowed or repository-local files, and retains the protected original. Unsupported changes and unmanaged destination collisions must fail without writes.

| Step | What the TUI does | Default |
| --- | --- | --- |
| Inspect | Read config origins and includes, existing identities and helpers, relevant path overrides, and repository locations under approved roots. | Read-only; no broad filesystem scan. |
| Select profiles and directories | Let the user enter an existing or new directory for each route, including narrower subroots. | Offer only `work` initially, with no preset directory. A blank entry returns to the profile without adding a route. |
| Reconcile existing config | Show where existing settings will continue to apply and what approved moves would change. | Keep current files, scope, and behavior. |
| Choose credentials | Offer existing authentication or the recommended HTTPS flow. Explain any dependency install, login, or persistent side effect separately. | Reuse a compatible setup; never silently install, log in, or switch accounts. |
| Review and apply | Show the paths, planned operations, and effective settings that will change. Let users go back or cancel, and skip optional actions. | No writes until approval; recheck for changes made since the preview. |
| Verify | Check effective Git identity and origin, matching credential configuration, and `gh` account where applicable. Offer network authentication checks separately. | Local checks first; no unexpected network calls. |

Create missing directories and configuration paths only after approval. Repeated setup with the same choices must leave effective configuration unchanged and must not add another include or history revision. If a requested action cannot be safely completed, explain what blocked it and how to continue; do not report a partial result as success.

### Verification examples

Check the effective author name and email, their origins, and the URL-matched credential helper settings in a repository using the selected route. For `gh`, verify the account separately. An approved network check such as `git ls-remote origin` can verify read access, but its success alone does not establish which account was used.

The original diagnostic commands below are useful when inspecting the setup manually. The tool should report only the settings needed to explain the result. Full config output may contain sensitive values and must not be copied into tool logs or shared without redaction.

```bash
# List every active setting and the exact file it originated from
git config --list --show-origin

# Verify which file won for a specific key
git config --show-origin user.email
git config --show-origin credential.helper
```

 
## 5. Listing and profile removal

- **List:** Show managed profiles, registered roots, identities, provider accounts, and configured authentication methods without exposing credentials. Listing works offline and does not change state.
- **Remove profile:** Preview managed files, includes, and references that would be removed. Remove only data the tool owns or has explicitly tracked for cleanup. Preserve pre-existing files, shared credentials, and resources still referenced by another profile. Removal must not erase the protected rollback baseline.
- **Repository cleanup:** Keep repositories by default. If requested, show exact paths, require a first yes/no confirmation, then require a second typed confirmation tied to that plan. Both prompts default to keeping the repositories. Re-check the approved targets before acting.
- **Repository safety:** Use macOS Trash for eligible repositories rather than permanent deletion. Do not follow symlinks or clean up ambiguous paths, linked worktrees, or repositories with local changes or work whose safety cannot be verified. No noninteractive bypass of the two confirmations in v1.
- **Uninstall:** Preview and confirm removal of the running portable install or verified system package. Require the current user's managed profiles to be detached first. Preserve state, Git configuration, repositories, credentials, and personal shell files. For the shared package, disclose the impact on other users before requesting administrator permission.

Candidate `gpm` operations: `setup`, `list`, `remove`, `rollback`, `nuke`, and a profile-aware `clone`. Subcommand names and flags beyond the required behavior are provisional.

 
## 6. Manifest, history, and rollback

### State location and baseline

- Keep the versioned manifest, size ledger, snapshots, and recovery journal in a private state directory. System and portable installations share the per-user default `~/Library/Application Support/GitProfileManager`. When saved state is outside the default or ambiguous, require the user to select an existing state directory before reuse without an override. The shell installer checks before replacing the binary; the system package defers selection to the user's first use. Remember only the approved path in a private per-user file without moving or merging history. An executable outside the system install path or a stable `bin` under the user's home requires an explicit stable, private state location. Never put mutable state in a shared executable directory.
- Before the first managed configuration change, record the original state of affected paths. Record file contents, existence or absence, permissions, and symlink targets as applicable. When a later operation takes over a new path, capture its pre-change state before first touching it. Protect these baseline records from pruning.
- Record managed files and their ownership, the approved changes, and enough information to undo or recover each configuration transaction. Version the manifest schema separately from configuration revisions. Upgrade handling must preserve the baseline and retained revisions, or refuse to modify state when it cannot read them safely.
- Do not collect credential-store contents. Treat opaque backups of existing Git config as sensitive because those files may already contain secrets. Restrict access to local state and redact paths or fields containing credential material from previews, diagnostics, and logs.

### Exclusive storage limit

- Keep the combined stored state **strictly below 100 MB**, defined as **100,000,000 bytes**. Count the manifest, ledger, snapshots, and recovery journal. Record per-version sizes and total stored bytes in the ledger and check actual on-disk sizes rather than trusting stale counters.
- Before an operation would reach or exceed the limit, prune the oldest eligible revisions until it fits. Never prune the initial baseline, first-touch baseline records, or data needed to recover an in-progress transaction. Pruning must leave retained revisions restorable.
- If protected state and the pending write cannot fit safely, refuse the configuration change without discarding the baseline. Serialize competing writers and account for staging or recovery space before applying changes.

### Restore and failure recovery

- `rollback` restores a retained configuration revision. `nuke` is equivalent to `rollback --initial`: it restores the configuration the tool took over to its original state, even after ordinary revisions have been pruned. Show what will be restored or removed and require approval. `nuke` does not delete repositories, revoke credentials, or erase the protected baseline.
- Restore original files and their locations. Remove tool-created config files only when safe, and remove tool-created directories only when empty. Detect edits made outside the tool and show conflicts instead of silently overwriting them. Do not undo unrelated changes made elsewhere on the system.
- Coordinate writes so interrupted operations have an explicit recovery path. Use safe replacement for individual files and a journal for multi-file transactions. Incomplete application or rollback must not be reported as success.
- Credential login, dependency installation, and moving repositories to Trash have external effects that configuration rollback cannot guarantee to undo. Disclose these limits before the user approves those operations. Rollback must not silently uninstall `gh`, revoke credentials, or promise repository recovery.

 
## 7. Non-functional requirements

- **Paths and portability:** Centralize platform path resolution and credential-store integration. Honor applicable overrides, including `HOME`, `PATH`, `XDG_CONFIG_HOME`, `GIT_CONFIG_GLOBAL`, and `GH_CONFIG_DIR`. Do not assume a Homebrew prefix or that `~/.gitconfig` is always the active global entry point. Support paths with spaces and preserve path and symlink semantics.

- **Runtime and distribution:** Ship a universal Apple Silicon and Intel binary as a portable `.zip` with its SHA-256 checksum on GitHub Releases. The default release does not require Developer ID signing or notarization and must disclose that in its release notes. With signed publishing explicitly enabled, publish a Developer ID-signed binary and macOS `.pkg`, notarize both downloads, and include both checksums. Do not fall back to unsigned publication on signing failure. Both official installers install to `~/.local/bin/gpm` for the current user only, without system PATH registration. Rust and Cargo are build tools, not runtime requirements. Commit `Cargo.lock`, build with locked dependencies, and reuse Cargo dependency caches in CI. Fetch optional authentication tooling only during an approved setup flow. Homebrew distribution is deferred.

- **PATH guidance:** The setup tree explains how to put `gpm` itself on PATH. For profile-aware `gh`, detect the current interactive zsh or bash startup file, preview the path, and append the launcher block only after separate approval. If setup is invoked through the sourced entry point, source the approved file in the original shell without launching another shell. Declining must leave startup files untouched.

- **Installer PATH setup:** Official installers disclose and include required per-user PATH setup for zsh and Bash. The shell installer skips the update if the directory is already on PATH. The GUI package installs the guarded block as the target account because it cannot see an open Terminal's PATH. The block adds `~/.local/bin` only when absent and does not reorder existing entries. An unsafe or unsupported update fails explicitly. Users manage binary locations and PATH for manual installs; discovery of other copies only helps locate existing state.
- **Installer migration:** Disclose and retarget every generated credential helper in the selected shared history, and any managed `gh` launcher, to the new executable when moving installations. Keep profiles, credentials, history, unmanaged configuration, and previous binaries. Refuse ambiguous state or conflicting Git edits rather than silently skipping the migration. Same-path reinstalls do not create an extra revision.
- **Local cache and offline behavior:** Listing and local inspection work without network access. The manifest is authoritative state, not a cache. Do not build a token cache. Any future discovery cache is disposable; stale cache entries cannot authorize config writes, pruning, or repository cleanup.
- **Safety and usability:** Make failures visible and actionable. Keep previews, local diagnostics, and logs free of credentials. Verify the effective configuration, not just the presence of files. Do not rely on global shell changes to make ordinary Git commands work.

 
## 8. Acceptance criteria

1. Getting Started offers adoption before creating a profile. Reusing the global author offers `work` by default; skipping GitHub CLI setup leaves its configuration unchanged. Moving a Git config preserves its original contents and previews any change in scope outside the managed root.
2. Verify the effective author and its origin in repositories under a managed root, a narrower subroot, a registered existing directory, and an unmanaged root. Existing local and worktree overrides continue to win where applicable.
3. Verify GitHub.com plus GHES and GitHub-compatible fallback scenarios separately from Bitbucket helper behavior. For two accounts on the same host, parallel Git operations from different roots use the intended credentials without relying on shared `gh` account switching. Verify first-clone behavior where account selection is otherwise ambiguous.
4. Repeat setup without producing duplicate entries or spurious revisions. Interrupt a multi-file change and confirm the recovery path restores a consistent state. Simulate an external config edit and confirm rollback surfaces the conflict.
5. Test retention below, at, and above 100,000,000 bytes. At the boundary, prune oldest eligible revisions or refuse the write. Verify that retained revisions still restore and that initial rollback works after pruning, including restoration of a moved config and paths that were originally absent.
6. Verify offline listing and that profile removal keeps repositories and shared credentials. Repositories move to Trash only after two valid confirmations, and a changed or ineligible target remains untouched.
7. Verify path overrides, paths with spaces, and the system installer and portable layouts on macOS. Verify that both executable architectures can list and inspect without Rust, Cargo, or network access.

 
## 9. Decisions to close before implementation

- Walk through a migration with an existing personal GitHub.com account, a work GitHub.com account, and GHES. Confirm the TUI previews, defaults, and handling of existing settings outside `~/work/`.
- Validate the intended Keychain and helper workflows, including how to verify storage without exposing tokens; identify the supported same-host and Bitbucket fallback combinations. Do not expand v1 to alternative profile selectors or isolated `gh` shell contexts without a separate decision.
- Confirm clone and linked-worktree routing behavior, the supported install/state directory layouts, the minimum macOS and tool versions, and the still-provisional CLI names and flags.

## Appendix A. Legacy manual setup examples

These original examples are reference only. The tool does not install the zsh hook or provision SSH in v1.

### Directory-switching zsh hook

This hook changes the shared active `gh` account and can interfere with other terminals. Its prefix tests can also match sibling directories such as `~/workspace`. It is not the tool's directory-routing mechanism.

```zsh
auto_switch_gh() {
  if [[ "$PWD" == "$HOME/work"* ]]; then
    gh auth switch --hostname github.com --user WORK_CLOUD_USERNAME >/dev/null 2>&1
  elif [[ "$PWD" == "$HOME/personal"* ]]; then
    gh auth switch --hostname github.com --user PERSONAL_USERNAME >/dev/null 2>&1
  fi
}

autoload -U add-zsh-hook
add-zsh-hook chpwd auto_switch_gh
auto_switch_gh
```

### Manual SSH setup for Git, with separate `gh` authentication

**Generate distinct keys and add them to macOS Keychain:**

```bash
ssh-keygen -t ed25519 -C "personal@example.com" -f ~/.ssh/id_ed25519_personal
ssh-keygen -t ed25519 -C "work@example.com" -f ~/.ssh/id_ed25519_work_cloud
ssh-keygen -t ed25519 -C "work@example.com" -f ~/.ssh/id_ed25519_work_ent

# Store key passphrases in macOS Keychain
ssh-add --apple-use-keychain ~/.ssh/id_ed25519_personal
ssh-add --apple-use-keychain ~/.ssh/id_ed25519_work_cloud
ssh-add --apple-use-keychain ~/.ssh/id_ed25519_work_ent
```

**Host aliases in `~/.ssh/config`:**

```ssh-config
Host github-personal
    HostName github.com
    User git
    AddKeysToAgent yes
    UseKeychain yes
    IdentityFile ~/.ssh/id_ed25519_personal

Host github-work-cloud
    HostName github.com
    User git
    AddKeysToAgent yes
    UseKeychain yes
    IdentityFile ~/.ssh/id_ed25519_work_cloud

Host github-work-ent
    HostName github.example.com
    User git
    AddKeysToAgent yes
    UseKeychain yes
    IdentityFile ~/.ssh/id_ed25519_work_ent
```

**`~/.gitconfig-personal`:**

```ini
[user]
    name = Personal Name
    email = personal@example.com

[url "git@github-personal:"]
    insteadOf = git@github.com:
```

**`~/.gitconfig-work`:**

```ini
[user]
    name = Work Name
    email = work@example.com

[url "git@github-work-cloud:"]
    insteadOf = git@github.com:

[url "git@github-work-ent:"]
    insteadOf = git@github.example.com:
```
