use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::common::{
    files::{self, Image},
    git, paths, process,
};

pub const MANAGED_HEADER: &str = "# Managed by GitProfileManager. Do not edit the routes here.\n";
pub(crate) const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";

pub fn has_managed_header(bytes: &[u8]) -> bool {
    bytes
        .strip_prefix(UTF8_BOM)
        .unwrap_or(bytes)
        .split_inclusive(|byte| *byte == b'\n')
        .any(|line| line == MANAGED_HEADER.as_bytes())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profiles {
    pub entries: BTreeMap<String, Profile>,
    pub archive: Option<Archive>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_original_in_place: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub adopted: BTreeMap<PathBuf, crate::adopt::Adopted>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciled_global: Option<Vec<u8>>,

    #[serde(
        default,
        alias = "prefer_profile_credentials",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub prefer_profile_config: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Archive {
    pub path: PathBuf,
    pub work_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub routes: BTreeMap<PathBuf, Route>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: git::GitSettings,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gh_isolated: bool,
}

pub(crate) struct RouteConfig<'a> {
    pub exe: &'a Path,
    pub default_branch: Option<&'a str>,
    pub gh_dir: Option<PathBuf>,
}

impl Profile {
    pub fn gh_dir(&self, paths: &paths::Paths, name: &str) -> Option<PathBuf> {
        self.gh_isolated
            .then(|| crate::gh_cli::profile_dir(paths, name))
    }

    pub(crate) fn route_config<'a>(
        &'a self,
        paths: &'a paths::Paths,
        name: &str,
    ) -> RouteConfig<'a> {
        RouteConfig {
            exe: &paths.exe,
            default_branch: self.default_branch.as_deref(),
            gh_dir: self.gh_dir(paths, name),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    pub name: String,
    pub email: String,
    pub accounts: BTreeMap<String, Account>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: git::GitSettings,
}

struct ConfigGroup {
    file: PathBuf,
    route: Route,
    roots: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub user: String,
    pub method: Method,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Method {
    Existing,
    Gh,
    Keychain,
    Manager,
}

impl Method {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Existing => "existing Git configuration",
            Self::Gh => {
                if cfg!(target_os = "macos") {
                    "GitHub CLI / Keychain"
                } else {
                    "GitHub CLI / keyring"
                }
            }
            Self::Keychain => {
                if cfg!(target_os = "macos") {
                    "macOS Keychain"
                } else {
                    "macOS Keychain (macOS only)"
                }
            }
            Self::Manager => "Git Credential Manager",
        }
    }

    pub(crate) fn config_helper(
        &self,
        exe: &Path,
        host: &str,
        user: &str,
        gh_dir: Option<&Path>,
    ) -> Result<Option<String>> {
        Ok(Some(match self {
            Self::Existing => return Ok(None),
            Self::Gh => {
                let mut helper = format!(
                    "!{} credential-helper {} {}",
                    process::shell_word(paths::text(exe)?),
                    process::shell_word(host),
                    process::shell_word(user)
                );
                if let Some(dir) = gh_dir {
                    helper.push_str(" --gh-config-dir ");
                    helper.push_str(&process::shell_word(paths::text(dir)?));
                }
                helper
            }
            Self::Keychain => "osxkeychain".into(),
            Self::Manager => "manager".into(),
        }))
    }
}

impl Route {
    pub(crate) fn render(&self, config: &RouteConfig<'_>, write_author: bool) -> Result<String> {
        let mut content = String::new();
        if write_author {
            validated_value(&self.name, "author name")?;
            validated_value(&self.email, "author email")?;
            content = format!(
                "[user]\n\tname = {}\n\temail = {}\n",
                git::quote(&self.name),
                git::quote(&self.email)
            );
        }
        if let Some(branch) = config.default_branch
            && !self
                .settings
                .contains_key(crate::reconcile::DEFAULT_BRANCH_KEY)
        {
            validated_value(branch, "initial branch name")?;
            content.push_str(&format!(
                "[init]\n\tdefaultBranch = {}\n",
                git::quote(branch)
            ));
        }

        for (host, account) in &self.accounts {
            validate_host(host)?;
            validated_value(&account.user, "account name")?;
            if let Some(helper) = account.method.config_helper(
                config.exe,
                host,
                &account.user,
                config.gh_dir.as_deref(),
            )? {
                let context = git::quote(&format!("https://{host}"));
                content.push_str(&format!(
                    "\n[credential {context}]\n\tusername = {}\n\thelper = \"\"\n\thelper = {}\n",
                    git::quote(&account.user),
                    git::quote(&helper)
                ));
                if matches!(account.method, Method::Keychain | Method::Manager) {
                    content.push_str("\tuseHttpPath = true\n");
                }
            }
        }
        content.push_str(&git::render_settings(&self.settings)?);
        Ok(content)
    }
}

impl Profiles {
    pub fn user_config(&self, original: Image) -> Image {
        match (&self.reconciled_global, original) {
            (None, original) => original,
            (Some(bytes), Image::File { mode, .. }) => Image::File {
                mode,
                bytes: bytes.clone(),
            },
            (Some(bytes), _) => Image::config(bytes.clone()),
        }
    }

    fn config_groups(&self, global: &Path, name: &str) -> Result<Vec<ConfigGroup>> {
        validate_name(name)?;
        let profile = self
            .entries
            .get(name)
            .context("The profile is not registered.")?;
        let mut groups: Vec<ConfigGroup> = Vec::new();
        let mut identities = BTreeMap::new();
        for (index, (root, route)) in profile.routes.iter().enumerate() {
            if self.adopted.contains_key(root) {
                continue;
            }
            if let Some(identity) = &route.identity {
                validate_name(identity)?;
                let author = (&route.name, &route.email);
                if let Some(previous) = identities.insert(identity, author) {
                    ensure!(
                        previous == author,
                        "Identity name {identity} is already used by a different author."
                    );
                }
            }
            if let Some(group) = groups.iter_mut().find(|group| {
                group.route.identity == route.identity
                    && group.route.name == route.name
                    && group.route.email == route.email
                    && group.route.settings == route.settings
                    && route.accounts.iter().all(|(host, account)| {
                        group
                            .route
                            .accounts
                            .get(host)
                            .is_none_or(|other| other == account)
                    })
            }) {
                group.route.accounts.extend(route.accounts.clone());
                group.roots.push(root.clone());
                continue;
            }
            let same_identity = groups.iter().any(|group| {
                group.route.identity == route.identity
                    && group.route.name == route.name
                    && group.route.email == route.email
            });
            let suffix = if same_identity {
                format!("-{name}.route.{index}")
            } else if let Some(identity) = &route.identity {
                format!("-{name}.{identity}")
            } else if groups.iter().any(|group| group.route.identity.is_none()) {
                // Older manifests may have multiple unnamed authors.
                format!("-{name}.identity.{index}")
            } else {
                format!("-{name}")
            };
            let mut file = sibling(global, &suffix)?;
            if self.adopted.values().any(|rule| rule.file == file) {
                file = sibling(global, &format!(".gitprofilemanager-generated{suffix}"))?;
            }
            groups.push(ConfigGroup {
                file,
                route: route.clone(),
                roots: vec![root.clone()],
            });
        }
        Ok(groups)
    }

    pub fn config_file(&self, global: &Path, name: &str, root: &Path) -> Result<PathBuf> {
        if let Some(adopted) = self.adopted.get(root) {
            let profile = &self.entries[name];
            let route = profile
                .routes
                .get(root)
                .context("The adopted route is not registered.")?;
            return if !adopted.in_place
                && adopted.needs_overlay(route, profile.default_branch.is_some())
            {
                sibling(
                    global,
                    &format!(
                        ".gitprofilemanager-adopted-{name}.{}",
                        self.route_index(name, root)?
                    ),
                )
            } else {
                Ok(adopted.file.clone())
            };
        }
        self.config_groups(global, name)?
            .into_iter()
            .find(|group| group.roots.iter().any(|path| path == root))
            .map(|group| group.file)
            .context("The route is not registered.")
    }

    pub fn share_accounts(&mut self, global: &Path) -> Result<()> {
        for name in self.entries.keys().cloned().collect::<Vec<_>>() {
            for group in self.config_groups(global, &name)? {
                for root in group.roots {
                    self.entries
                        .get_mut(&name)
                        .context("The profile is not registered.")?
                        .routes
                        .get_mut(&root)
                        .context("The route is not registered.")?
                        .accounts = group.route.accounts.clone();
                }
            }
        }
        Ok(())
    }

    pub fn matching(&self, directory: &Path) -> Option<(&str, &Path, &Route)> {
        self.matching_routes(directory).pop()
    }

    pub fn matching_routes(&self, directory: &Path) -> Vec<(&str, &Path, &Route)> {
        let mut routes = self
            .routes()
            .filter(|(_, root, _)| directory.starts_with(root))
            .collect::<Vec<_>>();
        routes.sort_by_key(|(_, root, _)| root.components().count());
        routes
    }

    pub fn validate_root(&self, name: &str, directory: &Path) -> Result<()> {
        ensure!(
            !self.routes().any(|(_, root, _)| root != directory
                && (self.adopted.contains_key(root) || self.adopted.contains_key(directory))
                && (root.starts_with(directory) || directory.starts_with(root))),
            "Adopted directories cannot be nested with other managed routes."
        );
        ensure!(
            !self.routes().any(|(profile, root, _)| profile != name
                && (root.starts_with(directory) || directory.starts_with(root))),
            "Overlapping directories must belong to the same profile to avoid inheriting another profile's credentials."
        );
        Ok(())
    }

    pub fn routes(&self) -> impl Iterator<Item = (&str, &Path, &Route)> {
        self.entries.iter().flat_map(|(name, profile)| {
            profile
                .routes
                .iter()
                .map(move |(root, route)| (name.as_str(), root.as_path(), route))
        })
    }

    pub fn has_route(&self, root: &Path) -> bool {
        self.entries
            .values()
            .any(|profile| profile.routes.contains_key(root))
    }

    pub(crate) fn marked_user_config(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let original = crate::adopt::remove_rules(
            bytes,
            self.adopted
                .iter()
                .filter_map(|(root, rule)| (!self.has_route(root)).then_some(rule)),
        )?;
        Ok(match original.strip_prefix(UTF8_BOM) {
            Some(contents) => [UTF8_BOM, MANAGED_HEADER.as_bytes(), contents].concat(),
            None => [MANAGED_HEADER.as_bytes(), original.as_slice()].concat(),
        })
    }

    pub fn render(
        &self,
        paths: &paths::Paths,
        original: &Image,
        create_adopted_roots: bool,
        owned_sources: &BTreeMap<PathBuf, Image>,
    ) -> Result<BTreeMap<PathBuf, Image>> {
        let global = &paths.global;
        let mut files = BTreeMap::new();
        if self.entries.is_empty() {
            return Ok(files);
        }

        ensure!(
            self.adopted.is_empty() || self.keep_original_in_place,
            "Adopted directory rules must be kept in the original global file."
        );
        let mut wrapper = String::new();
        let mut route_files = BTreeMap::new();
        for (name, profile) in &self.entries {
            let config = profile.route_config(paths, name);
            for group in self.config_groups(global, name)? {
                for root in group.roots {
                    route_files.insert(root, group.file.clone());
                }
                ensure!(
                    files
                        .insert(
                            group.file,
                            Image::config(group.route.render(&config, true)?)
                        )
                        .is_none(),
                    "Generated config paths conflict."
                );
            }
        }
        if let Some(archive) = &self.archive {
            ensure!(
                matches!(original, Image::File { .. }),
                "The original global config backup has no source."
            );
            ensure!(
                !files.contains_key(&archive.path),
                "The original config archive conflicts with a profile config."
            );
            files.insert(archive.path.clone(), original.clone());
            if !archive.work_only {
                wrapper.push_str(&git::include(&archive.path)?);
            }
        }

        for rule in self.adopted.values() {
            ensure!(
                !files.contains_key(&rule.file),
                "A generated config conflicts with an adopted file: {}",
                rule.file.display()
            );
        }
        let mut unique = BTreeSet::new();
        let mut routes = self.routes().collect::<Vec<_>>();
        routes.sort_by_key(|(name, root, _)| (root.components().count(), *name, *root));
        for (name, profile) in &self.entries {
            if profile.settings.is_empty() {
                continue;
            }
            let file = settings_file(global, name)?;
            ensure!(
                !self.adopted.values().any(|rule| rule.file == file)
                    && files
                        .insert(
                            file.clone(),
                            Image::config(git::render_settings(&profile.settings)?)
                        )
                        .is_none(),
                "The profile settings file conflicts with another config."
            );
            for root in profile.routes.keys() {
                if !profile
                    .routes
                    .keys()
                    .any(|parent| parent != root && root.starts_with(parent))
                {
                    wrapper.push_str(&git::conditional(root, &file)?);
                }
            }
        }

        for (name, root, route) in routes {
            let config = self.entries[name].route_config(paths, name);
            validate_name(name)?;
            self.validate_root(name, root)?;
            ensure!(
                unique.insert(root),
                "Directory has more than one profile: {}",
                root.display()
            );
            if let Some(archive) = &self.archive
                && archive.work_only
                && name == "work"
            {
                wrapper.push_str(&git::conditional(root, &archive.path)?);
            }

            let adopted_file;
            let adopted = self.adopted.get(root);
            let file = if let Some(adopted) = adopted {
                if adopted.in_place {
                    let Some(Image::File { mode, bytes }) = owned_sources.get(&adopted.file) else {
                        anyhow::bail!(
                            "Missing original adopted config: {}",
                            adopted.file.display()
                        );
                    };
                    let mut contents = bytes.clone();

                    let managed = route.render(&config, adopted.changes_author(route))?;
                    if !managed.is_empty() {
                        contents.extend_from_slice(b"\n\n# GitProfileManager-managed settings\n");
                        contents.extend_from_slice(managed.as_bytes());
                    }
                    ensure!(
                        files
                            .insert(
                                adopted.file.clone(),
                                Image::File {
                                    mode: *mode,
                                    bytes: contents,
                                },
                            )
                            .is_none(),
                        "A managed adopted config cannot be shared: {}",
                        adopted.file.display()
                    );
                    if create_adopted_roots
                        && adopted.needs_overlay(route, false)
                        && Image::capture(root)? == Image::Missing
                    {
                        files.insert(root.to_path_buf(), Image::Directory { mode: 0o700 });
                    }
                    continue;
                }
                let source = Image::capture(&adopted.file)?;
                ensure!(
                    matches!(source, Image::File { .. }),
                    "Adopted config is missing: {}",
                    adopted.file.display()
                );

                files.entry(adopted.file.clone()).or_insert(source);
                if !adopted.needs_overlay(route, config.default_branch.is_some()) {
                    continue;
                }
                adopted_file = self.config_file(global, name, root)?;
                ensure!(
                    !self.adopted.values().any(|rule| rule.file == adopted_file),
                    "A generated overlay conflicts with an adopted file: {}",
                    adopted_file.display()
                );
                ensure!(
                    files
                        .insert(
                            adopted_file.clone(),
                            Image::config(route.render(&config, adopted.changes_author(route))?),
                        )
                        .is_none(),
                    "Generated config paths conflict."
                );
                &adopted_file
            } else {
                &route_files[root]
            };
            wrapper.push_str(&git::conditional(root, file)?);
            if adopted.is_none_or(|rule| create_adopted_roots && rule.needs_overlay(route, false))
                && files::Image::capture(root)? == Image::Missing
            {
                files.insert(root.to_path_buf(), Image::Directory { mode: 0o700 });
            }
        }

        let global_image = if self.keep_original_in_place {
            ensure!(
                self.archive.is_none(),
                "Cannot keep and archive the same Git config."
            );
            let Image::File { mode, bytes } = original else {
                anyhow::bail!("There is no original Git config to keep in place.");
            };

            let mut bytes = self.marked_user_config(bytes)?;
            if !wrapper.is_empty() {
                bytes.extend_from_slice(b"\n\n");
                bytes.extend_from_slice(wrapper.as_bytes());
            }
            Image::File { mode: *mode, bytes }
        } else {
            Image::config(format!("{MANAGED_HEADER}{wrapper}"))
        };
        files.insert(global.to_path_buf(), global_image);
        for path in files.keys().cloned().collect::<Vec<_>>() {
            files::missing_parents(&path, &mut files)?;
        }
        Ok(files)
    }

    pub fn route_index(&self, name: &str, root: &Path) -> Result<usize> {
        self.entries[name]
            .routes
            .keys()
            .position(|path| path == root)
            .context("The route is not registered.")
    }
}

pub fn route_file(global: &Path, name: &str, index: usize) -> Result<PathBuf> {
    Ok(sibling(global, ".gitprofilemanager.d")?.join(format!("{name}-{index}.gitconfig")))
}

pub fn settings_file(global: &Path, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    sibling(global, &format!(".gitprofilemanager-settings-{name}"))
}

pub fn sibling(global: &Path, suffix: &str) -> Result<PathBuf> {
    let name = global
        .file_name()
        .context("Git config path has no file name")?;
    let mut name = name.to_os_string();
    name.push(suffix);
    Ok(global.with_file_name(name))
}

pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 48
            && name.bytes().all(|ch| ch.is_ascii_lowercase()
                || ch.is_ascii_digit()
                || ch == b'-'
                || ch == b'_'),
        "Profile names must contain 1-48 lowercase ASCII letters, digits, hyphens, or underscores."
    );
    Ok(())
}

pub fn validated_value(value: &str, description: &str) -> Result<()> {
    ensure!(
        !value.is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control),
        "Invalid {description}."
    );
    Ok(())
}

pub fn validate_host(host: &str) -> Result<()> {
    let (domain, port) = match host.split_once(':') {
        Some((domain, port)) => (domain, Some(port)),
        None => (host, None),
    };
    ensure!(
        !domain.is_empty()
            && domain.len() <= 253
            && domain.split('.').all(|label| !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'-'))
            && port.is_none_or(|port| port.parse::<u16>().is_ok_and(|number| number > 0)),
        "Enter a hostname (optionally with a port), not a URL."
    );
    Ok(())
}

pub fn https_host(url: &str) -> Result<&str> {
    let rest = url
        .strip_prefix("https://")
        .context("Use an HTTPS remote URL.")?;
    let (host, path) = rest
        .split_once('/')
        .context("An HTTPS remote must include a repository path.")?;
    validate_host(host)?;
    ensure!(
        !path.is_empty()
            && !url.chars().any(|ch| ch.is_whitespace() || ch.is_control())
            && !url.contains(['?', '#', '\\']),
        "Use an HTTPS URL without embedded credentials, query, or fragment."
    );
    Ok(host)
}
