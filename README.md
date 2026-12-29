# GitProfileManager

`gpm` is the GitProfileManager CLI for directory-based Git profiles on macOS, Linux, and Windows WSL. It keeps Git author identity separate from provider credentials and uses Git's own `includeIf` routing. See [the v1 specification](./spec.md).

See the [gpm manual](./docs/user-guide.md) for the full [command reference](./docs/user-guide.md#command-reference), examples, and setup walkthrough. Run `gpm -h` for built-in help or `gpm -v` to see the installed version.

[![Release gpm](https://github.com/pathikreet/gitprofilemanager/actions/workflows/release.yml/badge.svg)](https://github.com/pathikreet/gitprofilemanager/actions/workflows/release.yml)

## Install

`gpm` supports Apple Silicon and Intel macOS, Linux (`x86_64` and `aarch64`, glibc), and Windows WSL2 (with `$HOME` on `ext4`). You need Git, but **not Rust or Cargo**, and no administrator access is required.

Use the single-command installer from the [user guide](./docs/user-guide.md#install-from-the-terminal):

- **macOS, Linux, or inside WSL:**

  ```sh
  curl -fsSL https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.sh | sh
  ```

  To pin a release version, pass `-s -- v0.1.0` after `sh` (for example, `... | sh -s -- v0.1.0`).

- **Windows PowerShell (installs into WSL):**

  ```powershell
  irm https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.ps1 | iex
  ```

  To pin a version or target a specific WSL distro, set `$env:GPM_VERSION` and/or `$env:GPM_DISTRO` before running `irm ... | iex`, or invoke the script file directly with `-Version` / `-Distro` (e.g. `.\scripts\install.ps1 -Version 0.1.0 -Distro Ubuntu`; also supports `-DryRun`). If your default WSL distro is Alpine (musl), pass `-Distro Ubuntu` / `$env:GPM_DISTRO = 'Ubuntu'`.

> **Linux compatibility & CI note:** Prebuilt Linux binaries are built on `ubuntu-24.04` and require **glibc >= 2.39** (for example, Ubuntu 24.04+, Debian 13+, Fedora 40+, Arch, or current WSL Ubuntu). Older glibc distros (such as Ubuntu 22.04) and musl-based distros (such as Alpine) are not covered by the prebuilt binaries—build from source with `cargo install --path . --locked` on those systems. In CI, `aarch64` (`arm64`) Linux builds use the `ubuntu-24.04-arm` GitHub-hosted runner, which requires a **public GitHub repository**.

All official installers place the binary at `~/.local/bin/gpm` for the current user. On macOS, you can also [download the ZIP and install it manually](./docs/user-guide.md#optional-install-the-zip-manually), or—if a release offers one—use the optional signed [`.pkg` installer](./docs/user-guide.md#optional-install-the-signed-pkg) (macOS only; the default release is not Apple Developer ID-signed or notarized).

Platform differences to keep in mind:

- **State directory:** `~/Library/Application Support/GitProfileManager` on macOS; `${XDG_STATE_HOME:-$HOME/.local/state}/gitprofilemanager` on Linux and WSL.
- **Release archives:** Universal `.zip` (plus optional signed `.pkg`) on macOS; glibc `.tar.gz` archives (`x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`) on Linux and WSL.
- **Credentials and `gh`:** `gpm` requires `gh` tokens in the OS keyring—Keychain on macOS, or a Secret Service provider (`gnome-keyring` / KWallet) on Linux and WSL (plaintext `hosts.yml` tokens are rejected). The `osxkeychain` credential method is macOS-only, and Homebrew auto-install of `gh` is used only on macOS or when `brew` is on `PATH`.
- **Optional Trash cleanup:** Eligible repositories move to macOS Trash on macOS, and to the FreeDesktop XDG Trash (`$XDG_DATA_HOME/Trash` or `~/.local/share/Trash`) on Linux and WSL.

Building from source is optional: run `cargo install --path . --locked` with a native Rust toolchain. See [where state lives](./docs/user-guide.md#choose-where-state-lives) before switching between installation methods.

## Getting Started

Run `gpm setup` and follow five steps. Use `gpm setup --preview` first if you just want to inspect your existing config.

[![Getting Started demo: reuse your Git identity, choose a folder, keep your current sign-in, and review and apply the changes.](./docs/assets/getting-started.gif)](./docs/assets/getting-started.gif)

1. **Start with your existing Git setup.** Adopt a folder Git already knows about, or reuse your global Git name and email.
2. **Choose a folder.** If you haven't adopted one, pick where you keep your repositories and confirm your commit name and email. Changing how Git signs in over HTTPS is optional.
3. **Keep your existing Git settings.** For a new folder, you can use its profile settings first and keep global settings as a fallback. Adopted folders keep their existing Git rules by default.
4. **GitHub CLI sign-in.** Keep `gh` as it is unless you want a separate login. This is independent of your commit identity and Git sign-in.
5. **Review and apply.** Browse the proposed settings and file changes by section, then choose **Continue to approval**. Going back keeps your draft; canceling writes nothing. Run `gpm list` and `gpm check <repository>` to verify your setup.

The default name for a new profile is `work`; use `gpm setup --profile <name>` for a different one. To add more profiles before applying, choose **Open advanced setup** at review. After you save your first profile, `gpm setup` opens the editing tree.

In an interactive terminal, `gpm` opens full-screen views for command results, previews, and approvals. Use `gpm --plain <command>` for terminal text and numbered prompts with color instead of full-screen views. Set `NO_COLOR=1` for monochrome. Piped and redirected streams contain no terminal color codes.

If you select the GitHub CLI credential method for Git HTTPS, `gpm` can offer to install `gh` (when `brew` is available, or guide package-manager installation on Linux/WSL) and help with missing OS keyring logins (Keychain on macOS; Secret Service on Linux/WSL). To [enable profile-aware `gh` in your current shell](./docs/user-guide.md#profile-aware-gh), start setup with `source <(gpm setup-shell)` in zsh or use the Bash invocation in the guide. After you approve the PATH change, ordinary `gh` prefers the profile login and falls back to global if the profile has none. Use `gpm clone <https-url> <destination>` for a managed account when the initial clone needs an explicit Git credential route.

## Recovery and removal

- Old profile configs remain usable after upgrading. Run `gpm setup --migrate --preview`, then `gpm setup --migrate` to approve migration of all saved profiles to named files without opening the setup tree. Keep using your original state directory; migration preserves rollback history.
- `gpm uninstall --preview` shows what [uninstall](./docs/user-guide.md#gpm-uninstall) would remove. Detach managed profiles before uninstalling. State, repositories, and credentials are kept.
- `gpm history` lets you browse saved revisions and select one to review and approve a restore. In `gpm history --plain`, choose a revision from the text list to see its details and rollback command without applying anything.
- `gpm nuke --preview` previews restoration of the original Git configuration. Omit `--preview` to approve it interactively. `gpm rollback --initial` remains equivalent. Neither command deletes repositories, revokes credentials, or erases the baseline.
- `gpm rollback <revision>` reviews and restores a saved version; omit the revision to use the previous one. The review shows the target, profiles, and file changes before you approve.
- `gpm recover --preview` shows a previously approved interrupted transaction. Omit `--preview` to finish it after reviewing the plan.
- `gpm remove <profile> --preview` previews removal. Removing a profile keeps repositories by default. Optional Trash cleanup requires two confirmations, rejects repositories with unverifiable local work, and does not revoke account credentials.

Keep the state directory when upgrading or uninstalling the binary if you want to retain the original baseline. The manifest contains private copies of managed Git config, not an inventory of tokens. Do not share it. Rollback does not uninstall Homebrew dependencies, revoke credentials, or restore deleted or trashed repositories.

If a profile or retained revision was generated before the rename to `gpm`, its GitHub credential helper can still reference the old executable. Run `gpm setup --profile <existing-profile>` and approve the plan with the existing profile settings to refresh the managed helper paths.

## Development

See the [Developer Guide](./docs/developer-guide.md) for the architecture, an isolated setup walkthrough, credential and rollback invariants, and instructions for testing, extending, and releasing `gpm`.

To report a bug, propose a feature, or submit a pull request, see the [contributing guide](./CONTRIBUTING.md).
