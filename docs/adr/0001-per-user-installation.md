# ADR 0001: Share one per-user installation across official installers

**Status:** Accepted

## Context

The original macOS package installed `gpm` in `/usr/local/bin`, while the shell installer used `~/.local/bin`. Switching installers could leave two binaries on `PATH` and make existing profiles and rollback history appear to be missing when the copies resolved state differently. The installer used should not determine which history a user sees.

## Decision

- **One official binary per user.** All official macOS installers install or upgrade `$HOME/.local/bin/gpm` for the installing account. Do not write to system bin directories, register a system `PATH` entry, or install into another account. Each user installs their own copy. Manual installs outside the official path remain user-managed.
- **State is independent of the installer.** Use the CLI's existing state resolution rather than creating a package-specific directory. The macOS default is `~/Library/Application Support/GitProfileManager`. Reuse the sole known history at the default path automatically; require confirmation for non-default or ambiguous histories unless a valid choice has already been saved. `gpm state` can discover known legacy locations and accept an explicit custom location. It validates the existing manifest against the user's Git configuration and stores only the chosen path in `~/.gitprofilemanager-state-dir` (`0600`). Do not move, merge, or initialize over an existing history. On other commands, `--state-dir` and `GITPROFILEMANAGER_STATE_DIR` remain invocation overrides, not new installer defaults.

- **Separate state selection from installation.** The shell installer runs `gpm state` before replacing the binary. The GUI [postinstall hook](../../scripts/pkg-scripts/postinstall) runs as the validated target account and uses a saved choice or the unambiguous default. If a choice is required, ask the user to run the interactive shell installer rather than guessing or silently skipping the migration.
- **Transfer executable bindings, not state.** Both installers disclose and run `gpm migrate-install` by absolute path on the newly installed binary. The command retargets the selected history's generated Git credential helpers and managed `gh` link. It journals changed Git files as a revision, refuses drift, and leaves borrowed configuration and old binaries untouched. Rollback of a managed revision uses the invoking installation rather than restoring an obsolete helper path. No new history is created on a fresh install and no new revision is created when there is nothing to rebind.
- **Require idempotent `PATH` setup in official installers.** Disclose the shell change as part of Install rather than letting it be skipped when needed. Use `gpm add-to-path --yes`, not a separate shell editor or binary chooser. The shell installer skips editing if it sees the directory on PATH. The GUI cannot see an open Terminal's PATH and must not run user startup files to probe it; it installs the same guarded block in the default login shell's startup file. The block adds the official bin directory only if absent, leaving existing order intact. Unsafe or unsupported edits fail explicitly. Standalone `gpm add-to-path` still asks for approval unless passed `--yes`.

The [shell installer](../../scripts/install.sh), [package build](../../scripts/package-release.sh), and [package distribution definition](../../scripts/user-package.xml) implement this decision. The ZIP is the default release artifact; the shell installer verifies its checksum before extraction and checks the binary version before installation. Signing and notarization for the optional `.pkg` are release concerns, not a separate installation layout.

## Alternatives considered

- **Keep a system-wide `.pkg` alongside the per-user shell install.** Rejected because it gives the official installers different upgrade targets and leaves command resolution dependent on `PATH` order.
- **Choose the active binary through a launcher or symlink.** Rejected because it adds a second layer of command resolution without solving the underlying mismatch. Finding other binaries is useful for locating legacy state, not for selecting which `gpm` runs.

## Consequences

Switching official installers upgrades the same binary without changing the state location or requiring a history migration. Older system packages and manual binaries are not relocated or removed. `type -a gpm` may still list independently managed copies, and an earlier entry can still win. The guarantee is that the official installers do not introduce a second binary location or a duplicate `PATH` entry themselves.

## Checklist for future installers

- Verify a fresh install and an upgrade from another official installer use the same executable path and preserve both default and explicitly selected state.
- Verify that unresolved legacy state requires selection rather than silently starting a new history. Verify a different-path install updates every owned runtime binding and that rollback does not resurrect the old path. Verify that a same-path reinstall creates no extra revision.
- Verify a missing entry is added for a new shell and loading the startup file twice leaves only one official bin entry when starting without duplicates. Verify that an earlier manual copy is left untouched and retains its precedence. An installer must not report success when its required PATH setup fails.
- Verify the installer does not change other accounts, shared system paths, unmanaged Git configuration, credentials, or repositories. For a macOS `.pkg`, check the payload and current-user install domain, then verify the actual installation on a disposable Mac or VM.

For another operating system, define its native per-user executable and state locations before adding a delivery channel. Keep those locations consistent across official installers on that platform; the macOS paths above are not cross-platform defaults.
