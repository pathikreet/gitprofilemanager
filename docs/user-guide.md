# gpm User Guide

Set up Git profiles by directory, then keep using ordinary `git` and `gh` on macOS. A profile can have multiple directories, author identities, and provider accounts.

**Jump to:** [Install or upgrade](#install-or-upgrade) · [Set up a profile](#set-up-a-profile) · [Use Git](#use-git) · [Separate work and personal `gh`](#profile-aware-gh) · [Change or remove a profile](#change-or-remove-a-profile) · [Recover or undo](#recover-or-undo) · [Uninstall](#gpm-uninstall) · [Full reference](#full-reference)

For all commands, options, and edge cases, expand the relevant section in the [full reference](#full-reference) below or run `gpm <command> --help`. Replace example paths, hosts, and logins with yours.

## Install or upgrade

### Install from the terminal

1. `gpm` supports Apple Silicon and Intel macOS, Linux (`x86_64` and `aarch64`, glibc), and Windows WSL2 (with `$HOME` on `ext4`). With Git installed, run the single-command installer for your environment. The [shell installer](../scripts/install.sh) verifies the release archive checksum (`.zip` on macOS, `.tar.gz` on Linux/WSL) and installs to `~/.local/bin/gpm`; no administrator access, Rust, or Homebrew is required.

   - **macOS, Linux, or inside WSL:**

     ```sh
     curl -fsSL https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.sh | sh
     ```

     To install a specific release version:

     ```sh
     curl -fsSL https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.sh | sh -s -- v0.1.0
     ```

   - **Windows PowerShell (installs into WSL):**

     The [PowerShell installer](../scripts/install.ps1) installs `gpm` into your WSL distro (Git for Windows is managed separately):

     ```powershell
     irm https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.ps1 | iex
     ```

     To pin a version or select a specific distro:

     ```powershell
     $env:GPM_VERSION = '0.1.0'; $env:GPM_DISTRO = 'Ubuntu'; irm https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.ps1 | iex
     ```

     When running the script file directly, you can pass `-Version`, `-Distro`, and `-DryRun`:

     ```powershell
     .\scripts\install.ps1 -Version 0.1.0 -Distro Ubuntu
     ```

2. Open a new terminal (or WSL shell) and run `command -v gpm` and `gpm --version`. If `gpm` isn't found, run `"$HOME/.local/bin/gpm" add-to-path`, approve the change, and reopen the terminal. If an old copy wins, use the new binary by full path.
3. Run `gpm setup --preview` before changing anything.

**Upgrade:** Rerun the same installer. Reuse your existing history when prompted, then run `gpm history` to confirm your revisions are still there. The installer updates managed helper paths when switching from an old installation. For a manually moved binary or conflicting edits, see [installation migration](#state-and-installation-migration).

**Download blocked or timed out?** If the release files are reachable in your browser, [verify and install the ZIP manually](#optional-install-the-zip-manually) (macOS). The default macOS ZIP is not Developer ID-signed or notarized. If macOS blocks it, use a [signed `.pkg` when available](#optional-install-the-signed-pkg) (macOS only) or [build from source](#optional-build-from-source).

### Choose where state lives

Run `gpm state` to find or select an existing history. The default location depends on the platform:

- **macOS:** `~/Library/Application Support/GitProfileManager`
- **Linux / WSL:** `${XDG_STATE_HOME:-$HOME/.local/state}/gitprofilemanager` (`XDG_STATE_HOME` is honored only when set, non-empty, and absolute; otherwise `~/.local/state/gitprofilemanager`)

For a known custom location, use `gpm state --state-dir "/path/to/original/state"`. Do not initialize a second history against the same managed Git config. Keep the state directory private and retain it across upgrades and uninstall. See [state selection and overrides](#state-and-installation-migration).

## Set up a profile

Run `gpm setup` in an interactive terminal. When there are no saved profiles, the **Getting Started** wizard guides you through five steps:

1. **Start with your existing Git setup.** If Git already has a compatible rule for a folder, [adopt it](#adopt-an-existing-profile). Otherwise, start with the name and email from your global Git config.
2. **Choose a folder.** Confirm the adopted folders, or choose a root such as `~/Projects/Company` and confirm the name and email shown on commits. Keep your current Git sign-in unless you want `gpm` to select an HTTPS account for the folder. No repositories are moved.
3. **Keep your existing Git settings.** Use the recommended choices to keep global settings as a fallback and leave existing directory rules in place. Only change the original scope if you want those settings limited to work folders.
4. **GitHub CLI sign-in.** Keep `gh` as it is unless you want a [separate profile login](#profile-aware-gh). This does not set your Git commit identity or the account for Git pull and push.
5. **Review and apply.** Open any section to check the draft: profiles and folders, Git settings, GitHub CLI sign-in, or exact file changes. Choose **Continue to approval**, then **Apply changes** to save. To add more profiles before approval, choose **Open advanced setup**. Run `gpm list` to see your saved profiles.

Use **Up/Down** to select, **Enter** to continue, and **Esc** to go back. Use `gpm setup --plain` for numbered prompts and copyable output, or `gpm setup --preview` for read-only inspection. New profiles default to `work`; you can set a different name with `--profile personal`. After saving a profile, `gpm setup` opens the [editing tree](#walk-through-the-setup-tree).

**Which credential method?** For GitHub, choose **GitHub CLI / Keychain**; setup can offer to install `gh` via Homebrew and guide you through sign-in. Decline any `gh` prompt to configure Git for you. For other HTTPS providers, choose an already-installed Git Credential Manager or a compatible macOS Keychain helper. Skip enrollment to keep existing authentication, including SSH. See the [setup and credential reference](#setup-and-credential-reference).

### Adopt an existing profile

1. Run `gpm setup --preview` to see what can be adopted. In **Getting Started**, choose **Adopt a folder already configured in Git** and select the directory rule. In the editing tree, choose **Adopt existing Git profiles**.
2. Choose **Leave the original file untouched** for a separate override file, or **Manage the original file in place** if you want `gpm` to append settings to an eligible source. For an already adopted profile, use **Take ownership of …** in that profile's branch.

3. Apply and verify with `gpm list` and `gpm check` in an actual checkout. Adoption and ownership do **not** enroll provider accounts. An adopted GHES checkout can keep its existing Git settings even if `gpm list` shows an enrolled GitHub.com account elsewhere in the profile. Add a host under **Provider accounts** only if you want `gpm` to manage it.

See the [setup and credential reference](#setup-and-credential-reference) for adoption eligibility and restore behavior.

## Use Git

1. For a first private HTTPS clone using a managed account, use `gpm clone`. The destination must be under a registered root with an enrolled account for the URL's host. Use a URL without embedded credentials.

   ```sh
   gpm clone https://github.com/example-org/example-repo.git "$HOME/Projects/Company/example-repo"
   ```

2. From the checkout, run `gpm check .`. Verify the selected profile, effective author name and email, and the HTTPS routing for `origin`. Run it in the checkout, **not** just the profile root. Use the config origin to diagnose an override or unexpected selection in a linked worktree.
3. Keep using `git status`, `git commit`, `git pull`, and `git push`. If HTTPS fails, run `gpm check . --network` to check read access and, where applicable, the configured GitHub Keychain account. Read access by itself doesn't prove which account was used, especially on a public repo.

Git author identity, Git HTTPS login, and the active `gh` account are separate. A managed GitHub HTTPS route pins Git to the configured host and login; the next procedure controls which account ordinary `gh` commands see.

## Profile-aware `gh`

### Keep work global and sign in separately for personal

Use this when work has GitHub Enterprise Server and GitHub Enterprise Cloud logins and personal uses a different login on the same Cloud host. Keep both work logins in global `gh`; isolate only `personal`.

1. Start setup from zsh:

   ```zsh
   source <(gpm setup-shell)
   ```

   For Bash, use `source /dev/fd/3 3<<<"$(gpm setup-shell)"`. If you already ran plain `gpm setup`, follow its **ACTION REQUIRED** `source` instruction after approving the launcher.

2. In the **Getting Started** wizard’s **GitHub CLI sign-in** step, choose **Configure a profile login for GitHub CLI**. In the editing tree, open **Reconcile GitHub CLI configuration**. Then choose **Use a separate GitHub CLI login for a profile → personal**. Review and apply, then approve the separate shell launcher prompt. Adding an account under **Provider accounts** does not do this.
3. Run `type -a gh` in the same terminal. The `gitprofilemanager-gh-bin/gh` launcher must be first. **Don't sign in until it is**; if the real binary or an alias wins, the command can bypass the profile. If you declined launcher activation, rerun setup and review/apply again, even if the profile settings are already saved.
4. If personal is already active globally, switch global `gh` back to work. Use the **real** binary's path from `type -a gh`, not the launcher. Set the example values below to your real binary, Cloud hostname, and work login:

   ```sh
   real_gh=/opt/homebrew/bin/gh
   ghec_host=github.com
   work_login=your-work-login
   "$real_gh" auth switch --hostname "$ghec_host" --user "$work_login"
   ```

   No logout is needed to switch. If you want to remove the global personal login, use `"$real_gh" auth logout --hostname "$ghec_host" --user "$personal_login"` **before** the next step, after setting `personal_login` to your personal username. If the same login already exists in the isolated profile, don't log out globally without planning to sign in again: both configs can use the same Keychain entry.

5. From your registered personal directory, sign in without letting `gh` change Git's credential settings. Set the hostname even if you skipped step 4. Use Keychain; don't opt into insecure storage.

   ```sh
   ghec_host=github.com
   cd "$HOME/Projects/Personal" &&
     gh auth login --hostname "$ghec_host" --git-protocol https
   ```

6. In the same terminal, run `gh auth status --hostname "$ghec_host"` from each registered directory. Expect **work** active in work and **personal** active in personal. Once verified, use ordinary `gh` commands; changing directories selects the config without switching a shared account.

**Still seeing the same account?** Recheck `type -a gh`, confirm the folder with `gpm list`, and confirm both the separate-login choice and launcher approval. Until personal has a local login it falls back to global for `gh auth status`; `gh auth login` is routed locally for the first sign-in. After any local login, that profile uses its own config for **all** hosts. If the launcher reports a token override, unset the named variable in that shell before retrying.

See the [Git and GitHub CLI reference](#git-and-github-cli-reference) for moving a global config, startup file behavior, and disabling the launcher.

## Change or remove a profile

- **Edit an author, account, or root:** Run `gpm setup --profile work` (substitute the name). Open the directory branch, save the draft, and review/apply. Recheck the checkout with `gpm check .`.
- **Reconcile external edits:** If `gpm` reports **Drift Detected**, run `gpm setup --preview`. Review the affected scope in setup and choose **Keep as-is** or **Move to profile** where offered. Apply, then retry the original operation. Don't overwrite a file the preview flags for manual review.
- **Migrate old profile files:** Run `gpm setup --migrate --preview`, then `gpm setup --migrate` to approve the change using the original state. See the [setup and credential reference](#setup-and-credential-reference) for migration and drift handling.
- **Remove a profile:** Run `gpm remove work --preview`, then `gpm remove work` and approve. **Keep repositories and credentials** unless you deliberately want to clean up repos. Optional repository cleanup needs exact paths, safety checks, and two confirmations, including typing `TRASH work`. Eligible repos go to macOS Trash. See the [removal and recovery reference](#removal-and-recovery-reference) for eligibility checks.

## Recover or undo

| What you need | Preview or inspect | Apply after review |
| --- | --- | --- |
| Finish a previously approved interrupted change | `gpm recover --preview` | `gpm recover` |
| Restore the previous retained revision | `gpm rollback --preview` | `gpm rollback` |
| Restore a specific revision | `gpm history`, then `gpm rollback 2 --preview` | `gpm rollback 2` (replace `2` with the chosen revision) |
| Restore Git config from before `gpm` | `gpm nuke --preview` | `gpm nuke` (same as `gpm rollback --initial`) |

Recover a pending transaction before rolling back. If a command reports conflicting edits, inspect the reported path; don't delete state to clear a conflict. Rollback restores Git configuration, not `gh` logins, shell startup edits, or repos moved to Trash. See the [removal and recovery reference](#removal-and-recovery-reference).

## `gpm uninstall`

1. Use the same state as setup. Preview with `gpm nuke --preview` and run `gpm nuke` to restore the original Git config, or remove each managed profile. Uninstall refuses while profiles are still managed.
2. Run `command -v gpm` to confirm which copy you're removing. Run `gpm uninstall --preview`, then `gpm uninstall` and approve. If you installed with Cargo, detach profiles first and use `cargo uninstall gitprofilemanager` instead.
3. If you enabled profile-aware `gh`, remove only the marked **GitProfileManager: gh launcher** block from the startup file and open a new terminal. Uninstall keeps state, Git config, repos, credentials, and shell startup files. Keep any PATH entry shared by other tools.

For older system packages, see the [removal and recovery reference](#removal-and-recovery-reference). For other symptoms, see [troubleshooting](#troubleshooting).

## Full reference

Expand the relevant section for complete options, alternative workflows, and safeguards.

`gpm` lets you use work, personal, and custom Git profiles on an Apple Silicon or Intel Mac. Set up directory rules once, then keep using ordinary `git` and `gh` commands.

### Installation reference

<details>
<summary>Terminal installer and supported Macs</summary>

#### Install steps

The universal macOS ZIP works natively on Apple Silicon (`arm64`) and Intel (`x86_64`), not Linux. You need Git, but not Rust, Cargo, or Homebrew. The default ZIP contains a binary that is not Apple Developer ID-signed or notarized. If macOS blocks it, use a signed release when available or [build from source](#optional-build-from-source).

##### Terminal installation details

Paste this command into a macOS zsh, bash, or sh terminal. It downloads [the installer](../scripts/install.sh) to a temporary file and runs it only after the download succeeds. The installer verifies the latest release ZIP against its SHA-256 checksum **before** extracting it and installs `gpm` in `~/.local/bin` without administrator access.

```sh
(tmp=$(mktemp) && trap 'rm -f -- "$tmp"' EXIT &&
  curl -fsSL --proto '=https' --proto-redir '=https' -o "$tmp" \
    https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.sh &&
  /bin/sh "$tmp")
```

You can [review the installer](../scripts/install.sh) before running it. To install a specific [published version](https://github.com/pathikreet/gitprofilemanager/releases), add it as an argument before the closing `)`. Choose which history to reuse if asked. For unattended upgrades, set `GITPROFILEMANAGER_STATE_DIR` to the existing state directory first. Running the installer includes [adding `~/.local/bin` to PATH](#add-the-per-user-install-to-path) when it's missing and [moving managed helper references](#switch-from-an-older-installation) if needed. Older releases without migration support can only be installed this way when there is no earlier installation or managed state.

If you prefer to set PATH yourself, use this in your current zsh, bash, or sh terminal:

```sh
case ":${PATH-}:" in
    *":$HOME/.local/bin:"*) ;;
    *) export PATH="$HOME/.local/bin${PATH:+:$PATH}" ;;
esac
gpm --version
```

For future terminals, see [PATH help](#use-gpm-in-a-terminal-that-is-already-open).

</details>

### Optional: install the signed `.pkg`

<details>
<summary>Signed installer steps</summary>

Only signed releases include a `.pkg`. If the release has no `.pkg`, use the ZIP instructions above.

1. Download `gpm-<tag>-universal-apple-darwin.pkg` from [GitHub Releases](https://github.com/pathikreet/gitprofilemanager/releases).

2. Double-click the signed installer. The welcome screen explains that Install includes PATH setup for your zsh or Bash login shell and migrates managed helpers from an older binary when needed. The package installs `~/.local/bin/gpm` only for your account and doesn't change system PATH settings. If the Installer log says the history cannot be selected automatically, use the shell installer to choose it interactively.
3. In Terminal, run the following to review state and preview setup. If Terminal was already open, use the full path as shown or [activate the updated PATH](#use-gpm-in-a-terminal-that-is-already-open).

```sh
git --version
"$HOME/.local/bin/gpm" --version
"$HOME/.local/bin/gpm" state
"$HOME/.local/bin/gpm" setup --preview
```

</details>

### PATH and download verification

<details>
<summary>Repair PATH, activate an open shell, or verify a download</summary>

##### Add the per-user install to PATH

Both installers use a marked **GitProfileManager: gpm PATH** block that adds `~/.local/bin` only if it is absent when the shell starts. It doesn't reorder existing entries. The shell installer skips the edit if the directory is already on its PATH. The GUI cannot read your running Terminal's PATH, so it ensures the guarded block is in the account's default login startup file without running the file. If you use a custom zsh startup directory, use the shell installer from that zsh session so it can honor the exported `ZDOTDIR`.

To repair PATH yourself, run `"$HOME/.local/bin/gpm" add-to-path` from zsh or Bash. When run directly without `--yes`, it still asks before editing and makes no edit without a terminal. Using both official installers replaces the same binary. A separately managed copy, including an older system package at `/usr/local/bin/gpm`, is not automatically removed. `type -a gpm` can still show those copies or entries you added separately.

##### Use `gpm` in a terminal that is already open

For either official installer, run `"$HOME/.local/bin/gpm" setup`. For a manual install, use the path you chose.

Setup opens **PATH help** when `PATH` does not select the running executable. You can reopen it from the tree. It shows a guarded PATH update for the current shell and points to `gpm add-to-path` for future shells. Use `gpm setup --plain` for copyable scrollback. [Profile-aware `gh`](#profile-aware-gh) has a separate approval prompt.

##### Optional: verify either download

Download the matching `.sha256` file beside the `.pkg` or `.zip`. Run the check for the file you downloaded, replacing `v0.1.0` with its version:

```sh
shasum -a 256 -c gpm-v0.1.0-universal-apple-darwin.pkg.sha256
shasum -a 256 -c gpm-v0.1.0-universal-apple-darwin.zip.sha256
```

If verification fails, stop and re-download both files from the same release. A checksum checks the downloaded bytes; it does not replace macOS signature and notarization checks.

</details>

### Optional: install the ZIP manually

<details>
<summary>Manual ZIP installation steps</summary>

Download the universal `.zip` and its matching `.sha256` from [GitHub Releases](https://github.com/pathikreet/gitprofilemanager/releases), verify the checksum, and extract the ZIP. Put `gpm` in an existing user-owned `bin` directory on `PATH`. If you don't have one, run the following from the directory containing the extracted `gpm`:

```sh
mkdir -p "$HOME/.local/bin" &&
  install -m 755 gpm "$HOME/.local/bin/gpm"
case ":${PATH-}:" in
    *":$HOME/.local/bin:"*) ;;
    *) export PATH="$HOME/.local/bin${PATH:+:$PATH}" ;;
esac
gpm --version
```

The `export` applies to the current shell only. For future shells, follow the [PATH help](#use-gpm-in-a-terminal-that-is-already-open). For manual installs in another directory, substitute that directory and manage its PATH entry yourself.

</details>

### Optional: build from source

<details>
<summary>Source installation steps</summary>

Use a native Rust toolchain and run `cargo install --path . --locked` from the source directory. Homebrew's `rust` formula includes Cargo; `rustup` is optional. Add the actual Cargo install `bin` directory to `PATH` if needed. This is a fallback if a prebuilt release isn't available for your Mac.

</details>

### State and installation migration

<details>
<summary>State discovery, overrides, and moving managed helpers</summary>

##### State directory details

New `.pkg` and portable installations share `~/Library/Application Support/GitProfileManager` as the default per-user state directory. The sole history in that location is reused automatically. If saved state is found outside the default or more than one history is found, select one before migrating. The shell installer offers the choice before installing. The `.pkg` uses a previously saved choice or the unambiguous default; use the shell installer if you need to choose a history during install.

`gpm state` checks the default, `~/.local/bin/.gitprofilemanager`, and the old locations beside portable executables it finds on `PATH`. If you originally used a custom path, enter it when prompted or run `gpm state --state-dir "/path/to/original/state"`. An arbitrary custom location cannot be discovered unless you provide it. The selected directory must have an existing manifest for your global Git config. `gpm` saves only the directory path in a private `~/.gitprofilemanager-state-dir` file that both installed copies read; it never merges or moves histories.

For commands other than `gpm state`, `--state-dir` and `GITPROFILEMANAGER_STATE_DIR` temporarily override the saved selection without changing it. When running from a build directory, still provide an explicit state directory. Changing state locations does not migrate profiles. Do not initialize a second state directory against the same managed global Git config. An existing state directory must have permissions `0700`.

##### Switch from an older installation

When a selected history still points to another binary, both installers update its generated GitHub credential helpers and any managed `gh` launcher to use the new copy. The shell installer prints the changes; the `.pkg` discloses them on the welcome screen and records details in the Installer log. This preserves your existing profile names, accounts, Git settings, and rollback history. It doesn't edit borrowed or unmanaged Git config, delete the prior binary, or merge histories. A rollback to an earlier managed revision keeps its helpers pointed at the copy running the rollback.

For an already installed copy or a manual move to a stable, user-owned `bin` directory, run the new binary by full path to review and then apply the same change:

```sh
"$HOME/.local/bin/gpm" migrate-install --preview
"$HOME/.local/bin/gpm" migrate-install
```

If migration reports conflicting Git edits, review `gpm setup --preview` using the previous installation before retrying instead of overwriting them. Use the new binary for profile management even if an older copy is still earlier on `PATH`.

</details>

### Command reference

<details>
<summary>Complete command syntax and help flags</summary>

```text
gpm [--state-dir <PATH>] <COMMAND>
gpm --help | -h
gpm --version | -v
```

In the syntax below, brackets mark optional arguments and angle brackets mark values to replace. The paths, profile names, and URLs in the examples are illustrative. Quote paths that contain spaces.

In an interactive terminal, use **Page Up/Page Down** to scroll command results and **Enter** or **Esc** to close them. Use `gpm --plain <command>` for text and numbered prompts instead of a full-screen view. In a color-capable terminal, headings and prompts are cyan, success messages are green, and warnings and errors remain labeled. Set `NO_COLOR=1` for monochrome, or use `TERM=dumb` for unstyled text. Each piped or redirected stream stays free of color codes, even when the other stream still goes to a terminal. Read-only commands and previews never ask for approval, and `--plain` does not bypass confirmations. Installer steps remain noninteractive. `git clone` shows Git's native output. `gpm setup-shell` always emits an unstyled shell script.

| Command | Syntax | What it does |
| --- | --- | --- |
| [`setup`](#gpm-setup) | `gpm setup [--profile <PROFILE> \| --migrate] [--preview]` | Open Getting Started, edit profiles, inspect Git configuration, or migrate saved profiles to named files. |
| [`setup-shell`](#profile-aware-gh-details) | `source <(gpm setup-shell)` (zsh) | Set up profile-aware `gh` in the current shell. Run `gpm setup-shell -h` for the Bash example. Running `gpm setup-shell` alone only prints the script. |
| [`list`](#gpm-list) | `gpm list` | List managed profiles, directories, author identities, and provider accounts offline. |
| [`check`](#gpm-check) | `gpm check [<REPOSITORY>] [--network]` | Show effective Git identity and HTTPS routing. Defaults to the current directory. |
| [`clone`](#gpm-clone) | `gpm clone <URL> <DESTINATION>` | Clone an HTTPS repository using the profile for the destination directory. |
| [`remove`](#gpm-remove) | `gpm remove <PROFILE> [--preview]` | Remove a profile from managed Git configuration. Keep repositories unless you explicitly approve optional cleanup. |
| [`uninstall`](#gpm-uninstall) | `gpm uninstall [--preview]` | Remove this installed copy of `gpm`; retain private state and Git data. |
| [`history`](#gpm-history) | `gpm history` | Browse saved revisions and review restoring an older one. |
| [State selection](#choose-where-state-lives) | `gpm state [--state-dir <PATH>]` | Find or select the existing state shared by installed copies. |
| [`migrate-install`](#switch-from-an-older-installation) | `gpm migrate-install [--preview]` | Reconnect your Git profiles after moving or switching GPM installations by hand. Run it from the new copy using its full path. |
| [PATH setup](#add-the-per-user-install-to-path) | `gpm add-to-path` | Offer to add the official per-user install directory without duplicating it. |
| [`rollback`](#gpm-rollback) | `gpm rollback [<REVISION>] [--preview]` or `gpm rollback --initial [--preview]` | Restore a previous, specific, or initial revision. |
| [`nuke`](#gpm-nuke) | `gpm nuke [--preview]` | Restore the original Git configuration. Equivalent to `gpm rollback --initial`. |
| [`recover`](#gpm-recover) | `gpm recover [--preview]` | Inspect or finish an already approved interrupted transaction. |
| [`help`](#help-version-and-state) | `gpm help [<COMMAND>]` | Print general or command-specific help. |

##### Help, version, and state

```sh
gpm -h
gpm setup --help
gpm help rollback
gpm -v
```

- `--help` and `-h` work at the top level and on operational subcommands.
- `--version` and `-v` print the installed version at the top level. The older `-V` spelling still works.
- `--state-dir <PATH>` overrides `GITPROFILEMANAGER_STATE_DIR` for one invocation. It can go before or after a command, for example `gpm --state-dir "$HOME/.local/state/gitprofilemanager" list`. See [where state lives](#choose-where-state-lives) before changing this setting.

</details>

### Setup and credential reference

<details>
<summary>Directory layouts, adoption, credential methods, and drift</summary>

#### Understand what a profile controls

A profile can have one or more directory routes. Each route supplies a **Git author identity** (the name and email recorded in new commits) and can select **provider accounts** (the logins used for HTTPS Git operations). They are independent: changing your commit email does not change who can push.

| What you want | Suggested layout |
| --- | --- |
| Work only | Choose a directory for `work`, for example `~/Projects/Company`. Leave projects outside that root unmanaged. |
| Work and personal | Choose a separate folder for each profile. You can use different GitHub.com accounts even though both use the same host. |
| One work profile for several providers | On the `~/work` route, add a separate account for each applicable host, such as GitHub.com, your company GitHub Enterprise Server, and Bitbucket. |
| Different identities or accounts within work | Add a subroot such as `~/work/client-a` to the **same** `work` profile. The more specific route can override the author or account for a host; other provider routes can be inherited. |

You can register an existing directory without moving its repositories. Overlapping roots must belong to the same profile. Git selects these rules from the repository's **Git directory**, not just the current shell directory. For linked worktrees and nonstandard checkout layouts, use `gpm check` to verify the result rather than assuming it follows the checkout's visible path.

#### `gpm setup`

```sh
gpm setup --preview
gpm setup
gpm setup --profile personal
```

Use `--preview` to inspect existing Git configuration without opening the wizard or writing state. If there are no saved profiles, `gpm setup` opens the [Getting Started wizard](#set-up-a-profile). A new profile defaults to `work`; change that with `--profile personal`. To edit an existing profile, pass its name and open its directory branch.

##### Walk through the setup tree

Setup opens this tree when profiles are already saved or you choose **Open advanced setup** in the **Getting Started** review step.

The **Next** prompt tells you what still needs attention, and **Draft only** shows how many profiles and folders are in the draft. Use **Profiles and folders** to edit where each profile applies, **Git and GitHub settings** for global configuration and login choices, and **Review and finish** to inspect and approve the changes. A new profile opens with **Add or register a directory** selected unless setup finds an existing Git profile you can reuse.

Use **Up/Down** or `k`/`j` to select a row, **Enter** to open it, and **Left/Right** to fold or expand profiles. **Home/End** jump to the beginning or end, **?** reads full row details, and **Esc** goes back. In a field, **Ctrl+U** clears the prefilled value. In plain mode, enter `0` to go back in a menu or `:back` in a field.

1. **Reconcile Git configuration** if setup finds an unmanaged global config. If it detects existing `includeIf` directory rules, choose **Keep original settings in place (recommended)**. This leaves your original file contents and rule order intact and adds `gpm` routes after them. For other cases, you can archive the original intact and keep its settings global, or explicitly restrict it to work roots. Cancel if you don't want to apply any of those choices.
2. Expand **Profile: work** and select **Add or register a directory**. Type an existing or new path. No folder is preselected: `~/work` and `~/personal` are examples only. Use **Esc** or `:back` to return without choosing a path. Setup creates missing directories only after approval and won't move any repositories.

3. For the first directory, open **Git author identity** and enter the name and email for commits. Setup can offer your current global identity as a starting point. When adding another directory, setup displays the profile's existing identities and lets you reuse one or **Create a new named identity**. Custom identity names must be unique within that profile and use 1-48 lowercase ASCII letters, digits, hyphens, or underscores.

4. Open **Provider accounts** if you want `gpm` to configure HTTPS account selection. Choose **Add provider account**, enter the hostname, and choose a credential method. For **Provider account name (login identity)**, enter your username on that host, not a password or token. Add each host separately. Skip this step if you want to leave the existing credential setup alone.
5. Choose **Save directory to draft**. You can add another directory or go back to the setup tree and choose **Add profile**. Profile names use lowercase ASCII letters, digits, hyphens, or underscores, up to 48 characters.

6. Open **Reconcile GitHub CLI configuration** if you want to [move or set up a separate login](#profile-aware-gh). The default keeps the global config as-is.
7. Choose **Review changes** and open the sections you want to inspect. Choose **Continue to approval**, then **Apply changes**. Going back keeps staged routes. **Discard this profile's draft changes** restores a saved profile or removes a new draft profile. **Cancel setup** leaves Git and GitHub CLI configuration unchanged.

For example, to set up work and personal together, enter `~/Projects/Company` for `work`, return to **Setup tree**, choose **Add profile**, and enter `~/Projects/Side Projects` for `personal`. Review once, then run `gpm list` to see both profiles and the paths you chose. If all you need is work, don't add a second profile.

##### Profile config files

With the default global entry point, the primary identity uses `~/.gitconfig-<profileName>`. An alternative named `consulting` uses `~/.gitconfig-<profileName>.consulting`. Multiple directory `includeIf` rules can point to the same file. Distinct hosts with compatible accounts share that file, and the review shows those shared accounts for every affected directory. Different accounts or helpers for the same host remain in separate `.route.<index>` files so directory-specific selection still works.

The older `.gitconfig.gitprofilemanager.d/` layout continues working after upgrading. Read-only commands do not automatically migrate it. To migrate all saved profiles without opening the setup tree:

```sh
gpm setup --migrate --preview
gpm setup --migrate
```

Use your original state directory. Preview shows shared accounts and proposed file changes without writing; applying requires interactive confirmation. `--migrate` cannot be combined with `--profile` and does not import arbitrary unmanaged config files or enroll provider accounts. A regular approved setup also updates the layout. Old unnamed alternative identities receive `.identity.<index>` filenames. Rollback retains the old layout and original config snapshots. Existing unmanaged destination files and external changes block migration rather than being overwritten. An interrupted migration uses `gpm recover`; rerunning a completed migration makes no changes.

To edit a profile later, run `gpm setup --profile work` (replace `work` with the profile name). Open the directory branch to change **Git author identity**, or select an existing host in **Provider accounts** to edit or remove that credential route. To add a subroot, choose **Add or register a directory** in the same profile. Save the draft and review before applying.

##### Adopt an existing directory profile

Run `gpm setup --preview` to see whether Git has adoptable rules. You can run it outside the directories those rules match. In **Getting Started**, adopt folders in **Start with your existing Git setup**; after the first setup, use **Adopt existing Git profiles** in the tree. A rule pointing to `~/.gitconfig-work` suggests the label `work` regardless of `--profile`.

You don't need to re-enter the directory or author, or sign in again. Finish configuring any new profiles you want, or discard an empty draft you don't need, then select **Review changes**. If the rule is already wired directly into the global config, adoption records it in state and adds or moves the management comment to the top if needed. If the original rules were previously moved into a globally included archive, the review shows them returning to the global file in their original order. After approval, use `gpm list` to see the adopted profile and `gpm check <repository>` to check the settings Git actually applies. For an already managed setup, `gpm setup --migrate --preview` shows the comment move without applying it or asking you to sign in again.

Adoption supports direct, case-sensitive `gitdir:` directory rules with a trailing slash and a separate local config file under your home directory that defines the author name and email. It does not convert wildcard, case-insensitive, ambiguous, overlapping, indirectly included, or work-only archived rules. To preserve a rule without adopting it, choose **Keep original config and its includeIf rules in the global file** under **Reconcile Git configuration**.

When adopting a profile, choose **Manage the original file in place** to let `gpm` add settings directly to the existing file. For example, adding a GitHub.com account to `work` adds a managed credential section to `~/.gitconfig-work` without replacing the existing GitHub Enterprise helper. The original `includeIf` stays in the same position, so later Git settings can still override it. The file must be user-owned, not writable by others, and referenced only once directly by the global Git config. If the file is shared or you don't want `gpm` to edit it, choose **Leave the original file untouched** to use a separate override file.

For a previously adopted profile, run `gpm setup`, open **Profile: work → Take ownership of …**, and configure the account under the matching directory. Select **Review changes**, then **Apply changes** to approve it. Any existing `gpm` override for that directory moves into the original file. Existing sign-ins are not imported as provider accounts; `gpm clone` still requires a provider account configured through `gpm`.

Removing the profile or rolling back to a revision before `gpm` owned the file restores its original contents and permissions. Removing the last managed profile or rolling back to the initial state also restores the original global Git config, including its manual rules. `gpm` stops rather than overwriting external edits to the adopted file.

##### Choose an HTTPS credential method

| Method | When to choose it | What to expect |
| --- | --- | --- |
| **GitHub CLI / Keychain** | GitHub.com or GitHub Enterprise Server with a supported `gh` login. | `gpm` reuses `gh` or offers to install it through Homebrew after approval. If login is missing, follow the guided `gh` sign-in and let `gpm` recheck that the intended account is backed by Keychain. Decline any `gh` prompt to modify Git credential configuration: `gpm` will apply the approved Git settings itself. |
| **Git Credential Manager** | A supported provider where you already have Git Credential Manager installed and want its authentication flow. | The provider and helper handle login and OAuth where supported. `gpm` configures the Git route; it does not install Git Credential Manager or implement OAuth. |
| **macOS Keychain** | A provider that supports a Git HTTPS token and a compatible `osxkeychain` helper. | Follow the provider's token requirements. Use Git's credential flow, not the provider account name field, when a token is needed. |
| **No managed account for this host** | You already have a compatible credential setup and don't want `gpm` to replace it. | Leave this host unconfigured in **Provider accounts**. Your normal Git configuration still controls authentication. |

Enter hostnames such as `github.com`, `github.example.com`, or `bitbucket.org` without an `https://` prefix in the **Provider hostname** field. Provider support and OAuth availability depend on the host and helper; choosing a hostname doesn't create a login.

**Git vs. `gh`:** For managed GitHub credentials, `gpm` pins Git HTTPS requests to the configured host and username. GitHub CLI selects its own active account within the chosen configuration. The launcher selects that configuration for ordinary `gh` commands based on your current directory.

##### Prefer the profile and keep global Git defaults

If Git uses your global name, email, or account instead of the one you set for a folder, open **`gpm setup` → Git profile priority → Prioritise profile settings**, then select **Review changes** and **Apply changes**. This option applies to profiles whose Git config files GPM manages directly. It keeps your name, email, and managed HTTPS accounts in the same profile file (for example `~/.gitconfig-work`). If an older revision created a separate credential file, applying this change folds its settings back into the profile file.

Global defaults still apply outside the profile and to settings or hosts the profile does not override. Git's normal behavior still applies to multi-valued settings and to repository-local or command-line overrides. This option does not change ordinary `gh` logins or take ownership of borrowed files. Review any external Git changes first. **Keep current include order** stops automatic moves; use `gpm rollback` to restore an earlier order.

##### Reconcile changes made outside `gpm`

`git config`, `gh auth setup-git`, and `gh auth login` (when you let it configure Git) can edit files that `gpm` tracks. Before updating configuration or cloning, `gpm` stops and offers reconciliation. Read-only commands such as `gpm list` and `gpm check` point you to `gpm setup --preview` to see the choices. Apply and approve reconciliation first, then rerun the original command. Applying does not enroll credentials again, and changes only to `gh`'s login state are not Git config drift.

The `gpm list` warning starts with **Drift Detected** in the results view or, in plain mode, on standard error.

- **Keep as-is** (the default) keeps the change at its current scope. A global setting can affect repos outside your profiles; a global helper may pick the wrong account there. Keeping a directory-specific edit limits it to repos using that config, including any directories that share it.
- **Move to profile** puts a compatible change, such as `pull.rebase`, `init.defaultBranch`, an author edit, or a supported HTTPS helper, in one managed profile. It may replace settings there. Moving from global removes the direct setting from the global file; moving a profile edit restores its previous setting at the source. Moved global helpers are profile defaults, not new managed accounts. Explicit directory accounts and repository-local settings can still override defaults. Moving an initial branch does not rename existing branches.

The preview shows choices without printing values or writing files. Safe new directory rules can be adopted without taking ownership of their targets. There is no move for a deleted value or a setting that must stay at its current scope. Edits to adopted include files, unsupported changes to generated routes or helpers, and layouts that cannot be read safely require manual review; `gpm` leaves those files untouched and blocks writes and profile-aware clones until the conflict is resolved. Approved reconciliation keeps the protected original available for `gpm nuke`.

Existing SSH setups can keep working through ordinary Git. `gpm` does not generate SSH keys, install SSH aliases, alter remote URLs, or set up an automatic `gh` account-switching hook.

</details>

### Git and GitHub CLI reference

<details>
<summary>Global and isolated logins, shell activation, list, check, and clone</summary>

#### Profile-aware `gh` details

In the setup tree, open **Reconcile GitHub CLI configuration**:

- **Keep the global GitHub CLI config as-is** (default): leave it untouched. Profiles without a local login keep using it.
- **Move the global GitHub CLI config to a profile**: select a profile with a registered directory, then review and approve the move. All logins and settings in the existing folder move together, without copying credential files into GitProfileManager's manifest. Direct `gh` and profiles using the old global login for Git HTTPS may need a new global sign-in. The source must be a separate folder under your home directory containing only `config.yml`, `hosts.yml`, or both. If the move isn't supported or the destination already exists, keep global and sign in separately.
- **Use a separate GitHub CLI login for a profile**: leave the global config where it is. After applying setup and enabling the launcher, run `gh auth login --git-protocol https` from a directory in that profile. Use Keychain and decline any prompt to let `gh` configure Git credentials.

To have setup update and source the startup file automatically in the current shell, start it from zsh with:

```zsh
source <(gpm setup-shell)
```

For bash, including the version built into macOS, use:

```bash
source /dev/fd/3 3<<<"$(gpm setup-shell)"
```

You can append the usual setup options, such as `--profile personal`, to either command. After you apply the reviewed changes, setup shows the startup file it will update and asks for separate approval. Accept to append one marked `gh` PATH block and source that file in the current shell. No other terminal or shell is opened.

If you run plain `gpm setup` instead, look for **ACTION REQUIRED** at the end. Run the displayed `source` command at the same prompt to load the updated file, then use `git` and `gh` as usual. Future shells load the file automatically. Setup honors an exported `ZDOTDIR` and distinguishes login bash from non-login bash. It won't write through symlinked startup files or edit files outside your home directory.

Declining leaves your shell files untouched. You can enable it later by running setup again and selecting **Review changes**, even if no profile settings need updating. No activation is needed if you only use the global login. Use ordinary `gh` in the activated shell.

Keep typing `gh auth status`, `gh pr list`, and other `gh` commands as usual. The launcher uses the current directory, even for linked worktrees. If the profile has no local login, or the directory is outside all profiles, it uses the caller's global config. Once a profile has **any** local login, the local config is used for all hosts. `gh auth login` is the exception: in a profile set up for a separate login, it targets the profile even on the first sign-in. To sign in globally, run it from outside managed profiles. Scoped commands ask you to unset `GH_TOKEN`, `GITHUB_TOKEN`, `GH_ENTERPRISE_TOKEN`, or `GITHUB_ENTERPRISE_TOKEN` rather than letting it override the profile account.

Work and personal terminals can run `gh` concurrently without switching a shared account. Invoking the installed `gh` by absolute path or running with a PATH that doesn't include the launcher bypasses profile selection. To disable the launcher, remove the marked **GitProfileManager: gh launcher** block and start a fresh terminal. Rollback and `nuke` restore Git configuration, not the shell block or moved GitHub CLI logins.

#### `gpm list`

```sh
gpm list
```

In an interactive terminal, `gpm list` opens a read-only browser of your saved profiles and folders. Use **Up/Down** to move, **Left/Right** to fold or expand profiles, and **Enter** on a folder to see its commit identity, configured HTTPS accounts, and GitHub CLI profile setting. Press **Esc** to go back or exit. If a configuration file changed outside `gpm`, open **Drift Detected** to see the changed path and what to do next.

Use `gpm list --plain` for a text report grouped by profile. It shows the full folder paths, who commits in each folder, any saved Git HTTPS accounts, and whether a separate GitHub CLI login is enabled for the profile. For scripts, pipe or redirect `gpm list` without `--plain` to keep the original compact format. Both formats send warnings to standard error.

Neither view contacts providers or prints tokens. Run `gpm check` in a checkout when you want to see what Git and GitHub CLI are actually using, rather than what was saved.

#### `gpm check`

```sh
gpm check
gpm check "$HOME/Projects/Company/project"
gpm check "$HOME/Projects/Company/project" --network
```

Run `gpm check` with no arguments from inside a repository, or pass a repository path from anywhere. The report groups the selected profile, Git author identity, Git HTTPS credentials, and GitHub CLI login. A shared author config source is shown once; if the name and email come from different sources, each is labeled separately. Use `--plain` for the same groups without the full-screen UI, or `NO_COLOR=1` for monochrome.

For an HTTPS `origin`, `check` shows only that host. Use `gpm list` to see accounts for other hosts. The managed Git HTTPS login is configuration, not proof of the account Git authenticated as. `check` does not invoke credential helpers to discover an account, and hides raw credential settings.

The **GitHub CLI (gh)** section shows the active local login for that HTTPS host, based on the `gh` executable on `PATH` and the global or profile-specific config it would use in the checkout. This lookup is offline and does not verify the login. If a token environment variable takes precedence, the report names the variable but does not read out the token or claim an identity. To verify the `gh` login, run `gh auth status --hostname <host>` in the checkout.

From an affected checkout, commands including `gpm list` and `gpm --help` show a **[Credential Routing]** warning on stderr. It is advisory and offline: it does not sign in, modify configuration, or verify repository access. `gpm check <repository>` checks the given checkout; other commands check the current checkout, not a clone destination.

The warning is printed before the full-screen TUI opens and remains in terminal scrollback after it closes. Inside the TUI, the banner stays above the command content while you scroll or navigate. On smaller terminals, it reduces to a heading; press **F2** to read the full warning and **Esc** to return. Its red heading can blink if the terminal supports it; the details stay steady. With `--plain`, the heading keeps its color without blinking. Use `NO_COLOR=1` to disable both.

- **Git HTTPS:** The warning compares the effective helper chain and username with the enrollment for the origin host or, if there is none, the matching settings in the adopted profile's Git config. A later reset can remove the profile's helper, or an earlier helper can supply credentials first. If your main global Git config overrides a profile GPM manages directly, the banner points you to **`gpm setup` → Git profile priority → Prioritise profile settings**. For other Git conflicts, run `gpm setup --preview` to review the configuration. `gpm clone` can route the initial managed HTTPS clone, but does not fix credentials for later `git pull` or `git push`.
- **GitHub CLI:** Ordinary `gh` commands do not use Git's helper chain. The warning compares the active login with the enrolled GitHub CLI account or, if there is none, the login in the profile's isolated `gh` config for the origin host. It does not infer a login from another host or from the Git author identity. Run `type -a gh` and `gh auth status --hostname <host>` inside the checkout to check the launcher and login. A token override is reported by variable name only. The diagnostic uses executable lookup on `PATH`; it cannot see your shell's aliases or functions.

Without `--network`, `check` does not contact the remote. Add `--network` to check HTTPS read access to `origin` and verify the configured GitHub account in Keychain where applicable. Read access alone does not establish which account was used, especially for a public repository.

Pass an actual checkout, not just its profile root. For example, if `~/Projects/Company` contains a checkout named `project`, run `gpm check "$HOME/Projects/Company/project"`. If the checkout has no `origin`, `check` still shows the author settings but has no remote URL to use for its HTTPS credential report.

If a managed file differs from the saved revision, `check` warns, shows the live Git settings it can read, and exits nonzero. Any requested network check is skipped. `check` never rewrites the config. Use the reported path to review the external edit before running a command that changes configuration.

#### `gpm clone`

For the first private HTTPS clone, Git might not yet have a Git directory to match. Use `gpm clone` to select authentication based on where the repository will be stored:

```sh
gpm clone https://github.com/example-org/example-repo.git "$HOME/Projects/Company/example-repo"
```

Replace the example URL and path. The destination must be under a registered root with a managed account for the URL's host. Use a URL without embedded credentials. `gpm clone` adds the selected settings to that Git invocation only; afterward, use ordinary `git status`, `git commit`, `git pull`, and `git push`.

</details>

### Removal and recovery reference

<details>
<summary>Cleanup safeguards, uninstall, rollback, and interrupted transactions</summary>

#### `gpm remove`

Preview the removal first, then rerun without `--preview` when you're ready:

```sh
gpm remove work --preview
gpm remove work
```

The second command asks you to approve the configuration removal interactively. **Repositories and credentials are kept by default.** Removing a managed route or profile does not sign you out, delete Keychain entries, or revoke provider access. To change only an identity or provider account, use [`gpm setup`](#gpm-setup) instead.

If you explicitly choose **Review optional repository cleanup**, provide the exact paths to inspect. The tool lists eligible paths, asks for a first confirmation before checking remote refs, and then requires the exact phrase `TRASH work` (replace `work` with the profile name). Only after those confirmations and safety checks can an eligible checkout move to macOS Trash. Linked worktrees, nested repositories, ignored or untracked files, and local refs that can't be verified on HTTPS `origin` can block cleanup. If a check fails or you're unsure, keep the repository and inspect it separately. Declining cleanup does not prevent removing just the profile.

#### `gpm uninstall` details

```sh
gpm uninstall --preview
gpm uninstall
```

Check `command -v gpm` first if you have more than one copy, or invoke the one you want by its full path. The preview lists the paths it would remove. Without `--preview`, the command asks for confirmation. For a per-user install, only the executable is removed. The older system package at `/usr/local/bin/gpm` is different: its original uninstaller can also remove the system PATH registration and receipt, which affects all users and requires administrator permission.

Uninstall refuses to proceed while your profiles are still managed. Use the same state directory you used for setup, preview `gpm nuke --preview`, and run `gpm nuke` to restore your original Git configuration first. Alternatively, remove each managed profile with [`gpm remove`](#gpm-remove). On a shared Mac, have other users detach their profiles before removing the system package. Finish any interrupted transaction with [`gpm recover`](#gpm-recover) first.

Uninstall keeps your private state and rollback history, Git configuration, repositories, credentials, and shell startup files. If you added a `PATH` line solely for `gpm`, remove that line yourself; keep any shared directory that other tools use. If you installed with Cargo, detach the managed profiles and use `cargo uninstall gitprofilemanager` instead.

#### `gpm history`

```sh
gpm history
gpm history --plain
```

In an interactive terminal, `gpm history` shows saved revisions newest first, marks the current one, and shows the profile names and folder count for each. Use **Up/Down** to select a revision. Press **Enter** on an older revision or the protected original configuration to review what would change. Continue to approval and choose **Restore configuration** to apply it, or press **Esc** to return without changing anything.

An approved restore creates a new revision. If Git settings changed outside `gpm`, review them with `gpm setup --preview` and reconcile them in `gpm setup` before restoring from history.

`gpm history --plain` starts with just the revision list. In a terminal, type the menu number next to a revision and press **Enter** to see its details and the command to roll back to it. This does not apply the rollback. If output is redirected, `--plain` lists the revisions without prompting; omit `--plain` to keep the original compact format for scripts. Older revisions may be pruned to keep stored state below 100 MB, but the original baseline is retained.

#### `gpm rollback`

```sh
gpm rollback --preview
gpm rollback 2 --preview
gpm rollback 2
```

With no revision number, `rollback` targets the previous retained revision, or the initial baseline if there isn't an earlier retained revision. For a numbered rollback, replace `2` with a number shown by `gpm history`. A preview does not apply the plan. Rerun the same command without `--preview` to review and approve the restoration. `--initial` targets the protected baseline and cannot be combined with a revision number.

In the full-screen review, check the current and target revisions, the profiles that will remain, and the planned file changes. Press **Enter** to continue to the approval screen. **Cancel rollback** is selected by default; choose **Restore configuration** to apply the plan as a new revision. If the selected configuration is already in effect, there's nothing to approve.

#### `gpm nuke`

```sh
gpm nuke --preview
gpm nuke
```

`nuke` is short for `gpm rollback --initial`. Run the preview first. Without `--preview`, the command asks for approval before restoring the original Git configuration.

Rollback, including `nuke`, restores managed configuration, not external effects. It doesn't delete repositories or the protected baseline, uninstall Homebrew tools, undo provider logins, revoke tokens, or restore repositories moved to Trash. Keep your state directory when upgrading or uninstalling if you want to retain rollback history. The manifest contains private copies of Git config that can contain sensitive data; do not share or commit it.

If your setup already uses a managed GitHub credential helper, keep the `gpm` executable in a stable location. After moving it or upgrading from the old executable name, rerun setup for an existing profile and approve the plan with the same profile settings to refresh the helper paths.

#### `gpm recover`

```sh
gpm recover --preview
gpm recover
```

Use this when `gpm` reports a pending interrupted transaction. The preview lists changes that were previously approved. Run `gpm recover` to review and confirm finishing the transaction; it does not undo the changes. Recover first, then use `gpm rollback` if you still want to undo them.

If a managed file was edited outside `gpm` and the change conflicts with recovery or rollback, the tool stops instead of overwriting it. Inspect the reported path and preserve your edits; do not delete the state directory to clear a conflict.

</details>

### Troubleshooting

<details>
<summary>Symptoms and what to check</summary>

| Symptom | What to check |
| --- | --- |
| `gpm` isn't found | Try `"$HOME/.local/bin/gpm" --version`, then [check the PATH setting](#add-the-per-user-install-to-path). For a manual install, use the actual path you selected. |
| Setup needs a state directory | Supply `--state-dir` or `GITPROFILEMANAGER_STATE_DIR` if you are running from a build directory or another location with no default. Use a private path you own. |
| Interactive setup won't open | Run it in an interactive terminal. Use `gpm setup --preview` if you only need read-only inspection. |
| Review says a directory or reconciliation step is missing | Finish or discard the incomplete profile branch. If you selected work-only scope, make sure your draft contains a complete `work` profile or choose global scope. |
| The correct directory has the wrong commit email | Run `gpm check <repository>` and look at the config origin. Check whether a local override or a different Git directory (for example a linked worktree) is affecting selection. |
| GitHub HTTPS login is rejected | Confirm the hostname and login, check `gh auth status`, and check for a token override or a login not stored in Keychain. Do not include real tokens or credential output in a support request. |
| `gh` uses the wrong account but Git is correct | Run `command -v gh` to check that the launcher is first on PATH, then run `gh auth status` from the profile directory. |
| `gpm clone` can't find a route | Check that the destination lies under a registered directory and its HTTPS host has a managed account there. |
| An interrupted transaction blocks normal commands | Run `gpm recover --preview` before another setup or rollback. If a conflict is reported, resolve the conflicting change before retrying. |

See the [technical specification](../spec.md) for design decisions or the [Developer Guide](./developer-guide.md) to work on `gpm` itself.

</details>
