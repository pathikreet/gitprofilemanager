# GitProfileManager

`gpm` is the GitProfileManager CLI for directory-based Git profiles on Apple Silicon and Intel Macs. It keeps Git author identity separate from provider credentials and uses Git's own `includeIf` routing. See [the v1 specification](./spec.md).

See the [gpm manual](./docs/user-guide.md) for the full [command reference](./docs/user-guide.md#command-reference), examples, and setup walkthrough. Run `gpm -h` for built-in help or `gpm -v` to see the installed version.

[![Release gpm](https://github.com/pathikreet/gitprofilemanager/actions/workflows/release.yml/badge.svg)](https://github.com/pathikreet/gitprofilemanager/actions/workflows/release.yml)

## Install

On an Apple Silicon or Intel Mac, use the [one-command terminal installer](./docs/user-guide.md#install-from-the-terminal) or [download the ZIP and install it manually](./docs/user-guide.md#optional-install-the-zip-manually). Neither requires administrator access. You need Git, but **not Rust or Cargo**. Linux is not currently supported.

The default release is not Apple Developer ID-signed or notarized. If a release also offers a signed `.pkg`, you can [use it instead](./docs/user-guide.md#optional-install-the-signed-pkg). Both official installers use `~/.local/bin/gpm` for the current user.

Building from source is optional: run `cargo install --path . --locked` with a native Rust toolchain. See [where state lives](./docs/user-guide.md#choose-where-state-lives) before switching between installation methods.

## First use

**26-second setup demo:** Set up Git for a work folder, from choosing the folder to reviewing and applying your changes.

[![Setup demo: choose a project folder, set your commit name and email, review the draft, and approve the changes.](./docs/assets/setup-demo.gif)](./docs/assets/setup-demo.gif)

Follow along with the steps below:

1. Run `gpm setup --preview` to inspect Git without creating files.
2. Run `gpm setup` to open the setup tree. It starts with `work`; choose **Add profile** to draft `personal` or any custom profile in the same session. Use `gpm setup --profile <name>` to start with a different profile.

3. Follow the **Next** prompt at the top of setup. In **Profiles and folders**, choose **Add or register a directory**, then set the commit name and email and, optionally, **Provider accounts**. **Up/Down** moves, **Enter** opens, **Left/Right** folds or expands profiles, and **Esc** goes back. Save the folder to the draft. Compatible folders share `~/.gitconfig-<profileName>`; named identities use `~/.gitconfig-<profileName>.<identityName>`. Subroots inherit provider routes unless overridden, and overlapping roots must belong to the same profile.
4. If setup finds an unmanaged global config, choose how to preserve it under **Reconcile Git configuration**. A work-only include changes where existing settings apply. Choose **Review changes** to see a single plan, then **Apply changes** to approve it. Going back keeps the draft, and canceling applies nothing.

5. Run `gpm list` to browse saved profiles, or `gpm list --plain` to see folders and their settings grouped by profile in one text report. Run `gpm check <repository>` to see what a checkout actually uses. Add `--network` to check origin read access and the configured GitHub Keychain account.

**Profile first, global as fallback.** Choose **Git profile priority → Prioritise profile settings** so Git uses the name, email, and managed HTTPS account you set for a profile's folders. Global Git settings still apply outside those folders and for anything the profile doesn't set. GPM keeps the profile settings in their existing file, such as `~/.gitconfig-work`. See the [profile precedence ADR](./docs/adr/0002-profile-first-git-configuration.md).

In an interactive terminal, `gpm` opens full-screen views for command results, previews, and approvals. Use `gpm --plain <command>` for terminal text and numbered prompts with color instead of full-screen views. Set `NO_COLOR=1` for monochrome. Piped and redirected streams contain no terminal color codes.

If GitHub CLI is selected, the tool can install it using Homebrew after approval and guides the user through missing Keychain logins. Under **Reconcile GitHub CLI configuration**, keep your global login, move the existing config into a profile, or set up a separate profile login. To [enable profile-aware `gh` in your current shell](./docs/user-guide.md#profile-aware-gh), start setup with `source <(gpm setup-shell)` in zsh or use the Bash invocation in the guide. After you approve the PATH change, setup sources the updated file automatically without starting another shell. Keep using ordinary `gh`: it prefers the profile login and falls back to global if the profile has none. Git credential requests are pinned to the selected host and username. Use `gpm clone <https-url> <destination>` for a managed account when the initial clone needs an explicit route.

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
