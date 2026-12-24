# ADR 0002: Prefer profile Git settings and keep global defaults

**Status:** Accepted

## Context

Git reads includes where they appear. A global setting below a directory include can replace a profile's author identity. A later global credential helper reset can discard the profile's account-scoped HTTPS helper, even if both currently resolve to the same account. A separate generated credential file could fix helper order, but it split one profile across two files and did not fix author precedence.

## Decision

- **Profile first, global as fallback.** After approval in **Git profile priority → Prioritise profile settings**, load each existing in-place profile include once, after global defaults. Keep the whole in-place route, including author and managed HTTPS settings, in its existing file (for example `~/.gitconfig-work`).
- Preserve the selector, path, and relative order of the moved includes, as well as the settings and order of all other entries. Preserve the protected original Git files for recovery. Plan and verify the move using the normal configuration transaction. Preview never changes the files.
- Git's last value wins for scalar settings such as `user.email`. For an enrolled HTTPS host, render the helper reset before the profile's helper so a global helper cannot select a different account. When the profile does not override a setting or matching credential route, normal Git configuration still applies. Other multi-valued settings follow Git's native rules. This does not outrank repository-local or command-line Git settings or change the `gh` login configuration.
- Do not write to borrowed targets. Their overlays remain appropriate until the user expressly approves in-place ownership. The single-file decision does not remove any files needed for distinct directory routes or identities.

## Alternatives considered

- **Append a credential-only include.** Rejected because it duplicates the profile's configuration entry points and leaves other profile settings subject to later global defaults.
- **Remove global credentials or override repository config.** Rejected because it removes the fallback for unmanaged repositories or changes higher-priority Git configuration.

## Consequences

An approved update consolidates a tracked legacy credential overlay into the in-place file. Retained revisions still support cloning, executable rebinding, and rollback. **Keep current include order** stops future automatic moves, while rollback restores the order saved in an earlier revision.
