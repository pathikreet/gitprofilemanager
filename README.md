# GitProfileManager

`gpm` is the GitProfileManager CLI for directory-based Git profiles on Apple Silicon and Intel Macs. It keeps Git author identity separate from provider credentials and uses Git's own `includeIf` routing. See [the v1 specification](./spec.md).

See the [gpm manual](./docs/user-guide.md) for the full [command reference](./docs/user-guide.md#command-reference), examples, and setup walkthrough. Run `gpm -h` for built-in help or `gpm -v` to see the installed version.

[![Release gpm](https://github.com/pathikreet/gitprofilemanager/actions/workflows/release.yml/badge.svg)](https://github.com/pathikreet/gitprofilemanager/actions/workflows/release.yml)

## Install

On an Apple Silicon or Intel Mac, use the [one-command terminal installer](./docs/user-guide.md#install-from-the-terminal) or [download the ZIP and install it manually](./docs/user-guide.md#optional-install-the-zip-manually). Neither requires administrator access. You need Git, but **not Rust or Cargo**. Linux is not currently supported.

The default release is not Apple Developer ID-signed or notarized. If a release also offers a signed `.pkg`, you can [use it instead](./docs/user-guide.md#optional-install-the-signed-pkg). Both official installers use `~/.local/bin/gpm` for the current user.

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

If you select the GitHub CLI credential method for Git HTTPS, `gpm` can offer to install `gh` and help with missing Keychain logins. To [enable profile-aware `gh` in your current shell](./docs/user-guide.md#profile-aware-gh), start setup with `source <(gpm setup-shell)` in zsh or use the Bash invocation in the guide. After you approve the PATH change, ordinary `gh` prefers the profile login and falls back to global if the profile has none. Use `gpm clone <https-url> <destination>` for a managed account when the initial clone needs an explicit Git credential route.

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
