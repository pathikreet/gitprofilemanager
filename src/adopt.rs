use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    common::{
        files::Image,
        git::{Git, config_snapshot},
        paths::Paths,
        process,
    },
    profiles::{Profiles, Route, validate_name, validated_value},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Adopted {
    key: String,
    value: String,
    pub file: PathBuf,
    pub author_name: String,
    pub author_email: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_place: bool,
}

impl Adopted {

    pub fn same_source(&self, other: &Self) -> bool {
        self.key == other.key
            && self.value == other.value
            && self.file == other.file
            && self.author_name == other.author_name
            && self.author_email == other.author_email
    }

    pub fn verify_ownership(&self, paths: &Paths, entries: &[(Vec<u8>, Vec<u8>)]) -> Result<()> {

        let metadata = fs::symlink_metadata(&self.file)?;
        ensure!(
            self.file.starts_with(&paths.home)
                && !self.file.starts_with(&paths.state)
                && self.file != paths.global
                && self.file != paths.exe
                && metadata.is_file()
                && metadata.uid() == fs::metadata(&paths.home)?.uid()
                && metadata.mode() & 0o022 == 0,
            "The adopted config must be user-owned and not writable by others: {}",
            self.file.display()
        );
        let mut count = 0;
        let mut expected = false;
        for (key, value) in entries {
            if key != b"include.path"
                && !(key.starts_with(b"includeif.") && key.ends_with(b".path"))
            {
                continue;
            }

            let value = std::str::from_utf8(value).context("An include path is not UTF-8.")?;
            ensure!(
                (!value.starts_with('~') || value.starts_with("~/"))
                    && !value.starts_with("%(prefix)/"),
                "Cannot verify ownership while the global Git config uses an unsupported include path. Use a separate overlay instead."
            );
            let candidate = if let Some(relative) = value.strip_prefix("~/") {
                paths.home.join(relative)
            } else {
                paths
                    .global
                    .parent()
                    .context("Missing global config parent.")?
                    .join(value)
            };
            if candidate == self.file
                || fs::metadata(&candidate)
                    .is_ok_and(|other| other.dev() == metadata.dev() && other.ino() == metadata.ino())
            {
                count += 1;
                expected |= key == self.key.as_bytes() && value == self.value;
            }
        }
        ensure!(
            count == 1 && expected,
            "Cannot take ownership of {}: the original include must still exist and be the only direct global reference to that file.",
            self.file.display()
        );
        Ok(())
    }

    pub fn changes_author(&self, route: &Route) -> bool {
        route.name != self.author_name || route.email != self.author_email
    }

    pub fn needs_overlay(&self, route: &Route, has_default_branch: bool) -> bool {
        self.changes_author(route)
            || !route.accounts.is_empty()
            || !route.settings.is_empty()
            || has_default_branch
    }

    pub fn route(&self) -> Route {
        Route {
            identity: None,
            name: self.author_name.clone(),
            email: self.author_email.clone(),
            accounts: BTreeMap::new(),
            settings: BTreeMap::new(),
        }
    }

    pub fn suggested_profile(&self, global: &Path) -> &str {
        self.file
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix(global.file_name()?.to_str()?))
            .and_then(|suffix| suffix.strip_prefix('-'))
            .and_then(|name| name.split('.').next())
            .filter(|name| validate_name(name).is_ok())
            .unwrap_or("")
    }
}

#[derive(Default)]
pub struct Discovery {
    pub candidates: BTreeMap<PathBuf, Candidate>,
    pub notices: Vec<String>,
}

pub struct Candidate {
    pub rule: Adopted,
    pub source: Image,
}

pub fn discover(
    paths: &Paths,
    git: &Git,
    original: &Image,
    profiles: &Profiles,
) -> Result<Discovery> {
    let Image::File { bytes, .. } = original else {
        return Ok(Discovery::default());
    };
    discover_entries(paths, git, &git.entries_from_bytes(bytes)?, profiles)
}

pub fn discover_entries(
    paths: &Paths,
    git: &Git,
    entries: &[(Vec<u8>, Vec<u8>)],
    profiles: &Profiles,
) -> Result<Discovery> {
    let mut discovery = Discovery::default();
    let mut rules = BTreeMap::<PathBuf, Vec<(&str, &str)>>::new();
    for (key, value) in entries {
        let Some(selector) = key
            .strip_prefix(b"includeif.")
            .and_then(|key| key.strip_suffix(b".path"))
        else {
            continue;
        };
        let Some(directory) = selector.strip_prefix(b"gitdir:") else {
            if selector.starts_with(b"gitdir/i:") {
                discovery.notices.push(
                    "A case-insensitive directory include was preserved; gpm cannot adopt it as an exact directory route.".into(),
                );
            }
            continue;
        };
        let Some(root) = root(paths, directory)? else {
            discovery.notices.push(
                "A directory include with a pattern or non-directory selector was preserved for manual review.".into(),
            );
            continue;
        };

        let (Ok(key), Ok(value)) = (std::str::from_utf8(key), std::str::from_utf8(value)) else {
            discovery.notices.push(format!(
                "Preserved the include for {}: its path is not UTF-8.",
                root.display()
            ));
            continue;
        };
        rules.entry(root).or_default().push((key, value));
    }

    for (root, rules) in rules {
        if profiles.adopted.contains_key(&root) && profiles.has_route(&root) {
            continue;
        }
        if profiles
            .routes()
            .any(|(_, existing, _)| existing.starts_with(&root) || root.starts_with(existing))
        {
            discovery.notices.push(format!(
                "Preserved the include for {}: it overlaps a managed directory.",
                root.display()
            ));
            continue;
        }
        let [(key, value)] = rules.as_slice() else {
            discovery.notices.push(format!(
                "Preserved multiple existing includes for {}; review them before adopting this directory.",
                root.display()
            ));
            continue;
        };
        if profiles
            .archive
            .as_ref()
            .is_some_and(|archive| archive.work_only)
        {
            discovery.notices.push(format!(
                "Preserved {} in its work-only archive; adopting it in the parent would change its scope.",
                root.display()
            ));
            continue;
        }

        let Ok(file) = resolve_from_global(paths, value) else {
            discovery.notices.push(format!(
                "Preserved the include for {}: its target path is unsupported.",
                root.display()
            ));
            continue;
        };
        let source = if file != paths.global
            && file.starts_with(&paths.home)
            && !file.starts_with(&paths.state)
            && file != paths.exe
        {
            Image::capture(&file)
        } else {
            Ok(Image::Missing)
        };

        let Ok(source) = source else {
            discovery.notices.push(format!(
                "Preserved the include for {}: its target is not a readable, separate local config file.",
                root.display()
            ));
            continue;
        };
        let Image::File { bytes, .. } = &source else {
            discovery.notices.push(format!(
                "Preserved the include for {}: its target is not a separate local config file.",
                root.display()
            ));
            continue;
        };

        let entries = match git.entries_from_bytes(bytes) {
            Ok(entries) => entries,
            Err(error) => {
                discovery.notices.push(format!(
                    "Preserved the include for {}: Git could not parse its target ({error:#}).",
                    root.display()
                ));
                continue;
            }
        };
        let author = |wanted: &[u8]| {
            entries
                .iter()
                .rev()
                .find(|(key, _)| key == wanted)
                .and_then(|(_, value)| std::str::from_utf8(value).ok())
                .filter(|value| validated_value(value, "Git author field").is_ok())
        };
        let (Some(name), Some(email)) = (author(b"user.name"), author(b"user.email")) else {
            discovery.notices.push(format!(
                "Preserved the include for {}: its target does not directly define an author name and email.",
                root.display()
            ));
            continue;
        };
        discovery.candidates.insert(
            root,
            Candidate {
                rule: Adopted {
                    key: (*key).into(),
                    value: (*value).into(),
                    file,
                    author_name: name.into(),
                    author_email: email.into(),
                    in_place: false,
                },
                source,
            },
        );
    }
    Ok(discovery)
}

fn root(paths: &Paths, selector: &[u8]) -> Result<Option<PathBuf>> {
    let Ok(selector) = std::str::from_utf8(selector) else {
        return Ok(None);
    };

    if !selector.ends_with('/')
        || !(selector.starts_with('/') || selector.starts_with("~/") || selector.starts_with("./"))
        || selector.contains(['*', '?', '[', ']', '\\'])
        || selector.chars().any(char::is_control)
        || Path::new(selector)
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return Ok(None);
    }
    let root = resolve_from_global(paths, selector)?;
    Ok((root.parent().is_some()
        && root != paths.home
        && !paths.state.starts_with(&root)
        && !root.starts_with(&paths.state)
        && !paths.global.starts_with(&root))
    .then_some(root))
}

fn resolve_from_global(paths: &Paths, value: &str) -> Result<PathBuf> {
    anyhow::ensure!(
        !value.is_empty()
            && !value.chars().any(char::is_control)
            && (!value.starts_with('~') || value.starts_with("~/")),
        "Unsupported Git include path."
    );
    let file = Path::new(value);
    if file.is_absolute() || file.starts_with("~") {
        return paths.user_path(file);
    }
    let parent = paths
        .global
        .parent()
        .context("Global Git config has no parent")?;
    paths.user_path(&parent.join(file))
}

pub fn remove_rules<'a>(
    original: &[u8],
    rules: impl Iterator<Item = &'a Adopted>,
) -> Result<Vec<u8>> {
    let mut rules = rules.peekable();
    if rules.peek().is_none() {
        return Ok(original.to_vec());
    }
    let git = Git::find()?;
    let config = config_snapshot(original)?;
    for rule in rules {
        process::checked(
            git.command(None)
                .args(["config", "--file"])
                .arg(config.path())
                .args(["--fixed-value", "--unset-all", &rule.key, &rule.value]),
            "remove the adopted include rule from the proposed Git config",
        )?;
    }
    Ok(fs::read(config.path())?)
}

pub fn rules_after_defaults(
    git: &Git,
    original: &[u8],
    rules: &[&Adopted],
) -> Result<Option<Vec<u8>>> {
    let targets: BTreeSet<_> = rules
        .iter()
        .map(|rule| (rule.key.as_bytes(), Some(rule.value.as_bytes())))
        .collect();
    let entries = git.records_from_bytes(original)?;
    let (defaults, local): (Vec<_>, Vec<_>) = entries
        .iter()
        .partition(|(key, value)| !targets.contains(&(key.as_slice(), value.as_deref())));
    let found: BTreeSet<_> = local
        .iter()
        .map(|(key, value)| (key.as_slice(), value.as_deref()))
        .collect();
    ensure!(
        found == targets && local.len() == rules.len(),
        "Cannot move managed include rules that are missing or duplicated."
    );
    let ordered = defaults.into_iter().chain(local.iter().copied());
    if entries.iter().eq(ordered.clone()) {
        return Ok(None);
    }

    let mut reordered = remove_rules(original, rules.iter().copied())?;
    if !reordered.is_empty() && !reordered.ends_with(b"\n") {
        reordered.push(b'\n');
    }

    for (key, value) in &local {
        let selector = std::str::from_utf8(key)?
            .strip_prefix("includeif.")
            .and_then(|key| key.strip_suffix(".path"))
            .context("A managed directory include has an invalid selector.")?;
        let path = std::str::from_utf8(value.as_deref().context("An include needs a path.")?)?;
        ensure!(
            !selector.chars().chain(path.chars()).any(char::is_control),
            "Cannot move a directory include with control characters."
        );
        reordered.extend_from_slice(
            format!("\n[includeIf {}]\n\tpath = {}\n", crate::common::git::quote(selector), crate::common::git::quote(path)).as_bytes(),
        );
    }
    ensure!(
        git.records_from_bytes(&reordered)?.iter().eq(ordered),
        "Moving local includes would change an unrelated Git setting."
    );
    Ok(Some(reordered))
}
