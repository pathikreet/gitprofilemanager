use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    adopt,
    common::{
        files::{self, Change, Image, STATE_LIMIT},
        git::{self, Git},
        paths::{self, Paths, STATE_MANIFEST as MANIFEST},
        process,
        terminal::Tone,
    },
    gh_cli::ConfigMove,
    profiles::{Profile, Profiles, Route},
    reconcile,
};

const SCHEMA: u32 = 1;
const STAGING: &str = ".manifest-write";

type Images = BTreeMap<PathBuf, Image>;
type Changes = BTreeMap<PathBuf, Change>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub id: u64,
    pub profiles: Profiles,
    files: Images,
}

impl Revision {
    pub fn config_file(&self, global: &Path, profile: &str, root: &Path) -> Result<PathBuf> {
        let legacy = crate::profiles::route_file(
            global,
            profile,
            self.profiles.route_index(profile, root)?,
        )?;

        if !self.profiles.adopted.contains_key(root) && self.files.contains_key(&legacy) {
            return Ok(legacy);
        }
        let file = self.profiles.config_file(global, profile, root)?;
        ensure!(
            self.files.contains_key(&file),
            "The saved revision has no config file for this directory."
        );
        Ok(file)
    }

    pub fn legacy_credential_file(
        &self,
        global: &Path,
        profile: &str,
        root: &Path,
    ) -> Result<Option<PathBuf>> {
        if !self
            .profiles
            .adopted
            .get(root)
            .is_some_and(|rule| rule.in_place)
        {
            return Ok(None);
        }
        let file = crate::profiles::sibling(
            global,
            &format!(
                ".gitprofilemanager-credentials-{profile}.{}",
                self.profiles.route_index(profile, root)?
            ),
        )?;
        Ok((self.files.contains_key(&file)
            && !self.profiles.adopted.values().any(|rule| rule.file == file))
        .then_some(file))
    }

    pub fn first_changed_path(&self) -> Result<Option<&Path>> {
        for (path, expected) in &self.files {
            if Image::capture(path)? != *expected {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    fn rebind_helpers(&mut self, paths: &Paths, baseline: &Images) -> Result<BTreeSet<PathBuf>> {
        let mut configs = BTreeMap::<PathBuf, BTreeMap<String, String>>::new();
        for (name, root, route) in self.profiles.routes() {
            let accounts = route
                .accounts
                .iter()
                .filter(|(_, account)| account.method == crate::profiles::Method::Gh);
            let config = self.profiles.entries[name].route_config(paths, name);
            for (host, account) in accounts {
                let file = match self.legacy_credential_file(&paths.global, name, root)? {
                    Some(overlay) => overlay,
                    None => self.config_file(&paths.global, name, root)?,
                };

                ensure!(
                    !self
                        .profiles
                        .adopted
                        .values()
                        .any(|rule| rule.file == file && !rule.in_place),
                    "Refusing to change a borrowed Git config: {}",
                    file.display()
                );
                let helper = account
                    .method
                    .config_helper(config.exe, host, &account.user, config.gh_dir.as_deref())?
                    .context("A managed GitHub account must have a credential helper.")?;
                let key = format!("credential.https://{host}.helper");
                if let Some(other) = configs.entry(file).or_default().insert(key, helper.clone()) {
                    ensure!(other == helper, "Conflicting saved credential helpers.");
                }
            }
        }

        let mut replaced = BTreeSet::new();
        if configs.is_empty() {
            return Ok(replaced);
        }
        let git = Git::find()?;
        let new_prefix = format!("!{}", process::shell_word(paths::text(&paths.exe)?));
        for (file, helpers) in configs {
            let Some(Image::File { bytes, .. }) = self.files.get_mut(&file) else {
                anyhow::bail!("Missing managed credential config: {}", file.display());
            };
            let prefix = if self
                .profiles
                .adopted
                .values()
                .any(|rule| rule.file == file && rule.in_place)
            {
                let Some(Image::File { bytes, .. }) = baseline.get(&file) else {
                    anyhow::bail!("Missing original adopted config: {}", file.display());
                };
                bytes.as_slice()
            } else {
                &[]
            };
            let managed = bytes
                .strip_prefix(prefix)
                .context("The saved adopted config has changed outside the managed settings.")?;
            let records = git.records_from_bytes(managed)?;
            let mut config = std::str::from_utf8(managed)?.to_owned();
            for (key, new) in helpers {
                let values = records
                    .iter()
                    .filter(|(candidate, _)| candidate == key.as_bytes())
                    .map(|(_, value)| value.as_deref())
                    .collect::<Vec<_>>();
                let [Some(b""), Some(old)] = values.as_slice() else {
                    anyhow::bail!("Unexpected saved credential helper in {}.", file.display());
                };
                let old = std::str::from_utf8(old)?;
                if old == new {
                    continue;
                }
                let suffix = new
                    .strip_prefix(&new_prefix)
                    .context("Invalid generated helper.")?;
                let old_word = old
                    .strip_prefix('!')
                    .and_then(|value| value.strip_suffix(suffix))
                    .context("The saved credential helper does not match the managed account.")?;
                let old_exe = old_word
                    .strip_prefix('\'')
                    .and_then(|value| value.strip_suffix('\''))
                    .context("The saved credential executable is not a generated shell word.")?
                    .replace("'\\''", "'");
                ensure!(
                    Path::new(&old_exe).is_absolute() && process::shell_word(&old_exe) == old_word,
                    "The saved credential helper has an invalid executable path."
                );
                let before = format!("\thelper = {}\n", git::quote(old));
                ensure!(
                    config.match_indices(&before).count() == 1,
                    "Cannot safely locate the generated credential helper in {}.",
                    file.display()
                );
                config = config.replacen(&before, &format!("\thelper = {}\n", git::quote(&new)), 1);
                replaced.insert(PathBuf::from(old_exe));
            }
            *bytes = [prefix, config.as_bytes()].concat();
        }
        Ok(replaced)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Ledger {
    total_bytes: u64,
    revisions: BTreeMap<u64, u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    schema: u32,
    global: PathBuf,
    baseline: Images,
    revisions: Vec<Revision>,
    pending: Option<Changes>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    gh_move: Option<ConfigMove>,
    ledger: Ledger,
}

pub struct Store {
    directory: PathBuf,
    manifest: Manifest,
}

pub struct Plan {
    base: Manifest,
    prepared: Manifest,
    unchanged: Images,
    retained_directories: Vec<PathBuf>,
}

pub struct Reconciliation {
    profiles: Profiles,
    observed: Images,
    pub adopted: Vec<(String, PathBuf)>,

    pub edits: Vec<Drift>,
}

pub enum Drift {
    Settings {
        profile: Option<String>,
        edits: Vec<reconcile::SettingEdit>,
    },
    Routes {
        profile: String,
        file: PathBuf,
        changes: Vec<(PathBuf, Route, Route)>,
    },
}

impl Drift {
    pub fn source(&self) -> Option<&str> {
        match self {
            Self::Settings { profile, .. } => profile.as_deref(),
            Self::Routes { profile, .. } => Some(profile),
        }
    }

    pub fn can_move(&self) -> bool {
        match self {
            Self::Settings { edits, .. } => edits.iter().all(reconcile::SettingEdit::can_move),
            Self::Routes { changes, .. } => {
                changes.iter().any(|(_, before, after)| before != after)
                    && changes.iter().all(|(_, before, after)| {
                        before
                            .accounts
                            .keys()
                            .all(|key| after.accounts.contains_key(key))
                            && before.settings.keys().all(|key| {
                                after
                                    .settings
                                    .get(key)
                                    .is_some_and(|values| !values.is_empty())
                            })
                            && after.settings.values().all(|values| !values.is_empty())
                    })
            }
        }
    }

    pub fn keys(&self) -> BTreeSet<String> {
        match self {
            Self::Settings { edits, .. } => edits.iter().map(|edit| edit.key.clone()).collect(),
            Self::Routes { changes, .. } => {
                let mut keys = BTreeSet::new();
                for (_, before, after) in changes {
                    if before.name != after.name {
                        keys.insert("user.name".into());
                    }
                    if before.email != after.email {
                        keys.insert("user.email".into());
                    }
                    keys.extend(
                        before
                            .accounts
                            .keys()
                            .chain(after.accounts.keys())
                            .filter(|host| before.accounts.get(*host) != after.accounts.get(*host))
                            .map(|host| format!("credential.https://{host}.{{account}}")),
                    );
                    keys.extend(
                        before
                            .settings
                            .keys()
                            .chain(after.settings.keys())
                            .filter(|key| before.settings.get(*key) != after.settings.get(*key))
                            .cloned(),
                    );
                }
                keys
            }
        }
    }
}

impl Reconciliation {
    pub fn destinations(&self, edit: &Drift) -> impl Iterator<Item = &str> {
        let source = edit.source();
        let can_move = edit.can_move();
        self.profiles
            .entries
            .iter()
            .filter(move |(name, profile)| {
                can_move && Some(name.as_str()) != source && !profile.routes.is_empty()
            })
            .map(|(name, _)| name.as_str())
    }
}

fn add_setting_edits(
    edits: &mut Vec<Drift>,
    profile: Option<&str>,
    settings: Vec<reconcile::SettingEdit>,
) {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for edit in settings {
        let group = if edit.key.starts_with("credential.") {
            edit.key
                .rsplit_once('.')
                .map(|(section, _)| section)
                .unwrap_or(&edit.key)
        } else {
            &edit.key
        };
        groups.entry(group.to_owned()).or_default().push(edit);
    }
    edits.extend(groups.into_values().map(|edits| Drift::Settings {
        profile: profile.map(str::to_owned),
        edits,
    }));
}

fn keep_edit(profiles: &mut Profiles, edit: &Drift) -> Result<()> {
    match edit {
        Drift::Settings {
            profile: Some(name),
            edits,
        } => {
            let settings = &mut profiles
                .entries
                .get_mut(name)
                .context("The saved profile is missing.")?
                .settings;
            for edit in edits {
                if edit.values.is_empty() {
                    settings.remove(&edit.key);
                } else {
                    settings.insert(edit.key.clone(), edit.values.clone());
                }
            }
        }
        Drift::Settings { profile: None, .. } => {}
        Drift::Routes {
            profile, changes, ..
        } => {
            let routes = &mut profiles
                .entries
                .get_mut(profile)
                .context("The saved profile is missing.")?
                .routes;
            for (root, _, after) in changes {
                routes
                    .get_mut(root)
                    .context("The saved profile route is missing.")?
                    .clone_from(after);
            }
        }
    }
    Ok(())
}

fn move_setting(profile: &mut Profile, key: &str, values: &[Option<String>]) -> Result<()> {
    let value = || {
        values
            .last()
            .and_then(Option::as_ref)
            .context("The moved setting needs a value.")
    };
    match key {
        "user.name" | "user.email" => {
            for route in profile.routes.values_mut() {
                if key == "user.name" {
                    route.name.clone_from(value()?);
                } else {
                    route.email.clone_from(value()?);
                }
            }
        }
        reconcile::DEFAULT_BRANCH_KEY => {
            profile.default_branch = Some(value()?.clone());
            for route in profile.routes.values_mut() {
                route.settings.remove(key);
            }
        }
        _ => {
            profile.settings.insert(key.to_owned(), values.to_vec());
            for route in profile.routes.values_mut() {
                route.settings.remove(key);
            }
        }
    }
    Ok(())
}

fn move_route_edit(
    profile: &mut Profile,
    before: &Route,
    after: &Route,
    mut claim: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    for (key, old, new) in [
        ("user.name", &before.name, &after.name),
        ("user.email", &before.email, &after.email),
    ] {
        if old != new {
            claim(key)?;
            move_setting(profile, key, &[Some(new.clone())])?;
        }
    }
    for (host, account) in &after.accounts {
        if before.accounts.get(host) != Some(account) {
            claim(&format!("credential.https://{host}.{{account}}"))?;
            for route in profile.routes.values_mut() {
                route.accounts.insert(host.clone(), account.clone());
            }
        }
    }
    for (key, values) in &after.settings {
        if before.settings.get(key) != Some(values) {
            claim(key)?;
            move_setting(profile, key, values)?;
        }
    }
    Ok(())
}

impl Manifest {
    fn new(global: &Path) -> Self {
        Self {
            schema: SCHEMA,
            global: global.to_owned(),
            baseline: BTreeMap::new(),
            revisions: Vec::new(),
            pending: None,

            gh_move: None,
            ledger: Ledger::default(),
        }
    }

    fn encode(&mut self) -> Result<Vec<u8>> {
        self.ledger.revisions = self
            .revisions
            .iter()
            .map(|revision| Ok((revision.id, serde_json::to_vec(revision)?.len() as u64)))
            .collect::<Result<_>>()?;
        loop {
            let bytes = serde_json::to_vec(self)?;
            let length = bytes.len() as u64;
            if self.ledger.total_bytes == length {
                return Ok(bytes);
            }
            self.ledger.total_bytes = length;
        }
    }
}

impl Store {
    pub fn load(paths: &Paths) -> Result<Self> {
        let manifest = read(&paths.state, &paths.global)?;
        Ok(Self {
            directory: paths.state.clone(),
            manifest,
        })
    }

    pub fn current(&self) -> Result<Revision> {
        ensure!(
            self.manifest.pending.is_none(),
            "An interrupted transaction is pending. Run `recover --preview`."
        );
        Ok(self.manifest.revisions.last().cloned().unwrap_or_default())
    }

    pub fn revisions(&self) -> impl DoubleEndedIterator<Item = &Revision> {
        self.manifest.revisions.iter()
    }

    pub fn original(&self) -> Result<Image> {
        self.manifest
            .baseline
            .get(&self.manifest.global)
            .cloned()
            .map_or_else(|| Image::capture(&self.manifest.global), Ok)
    }

    pub fn edit(&self, paths: &Paths, profiles: Profiles) -> Result<Plan> {
        self.edit_from(paths, self.current()?, profiles, &Images::new())
    }

    pub fn edit_with_gh(
        &self,
        paths: &Paths,
        profiles: Profiles,
        movement: Option<ConfigMove>,
    ) -> Result<Plan> {
        let current = self.current()?;
        let mut plan = self.edit_from(paths, current.clone(), profiles, &Images::new())?;
        if let Some(movement) = movement {
            let desired = plan
                .prepared
                .revisions
                .last()
                .context("Configure a profile before moving its GitHub CLI login.")?;
            ensure!(
                !current
                    .files
                    .keys()
                    .chain(desired.files.keys())
                    .any(|path| movement.contains(path))
                    && !desired
                        .profiles
                        .routes()
                        .any(|(_, root, _)| movement.contains(root)),
                "The GitHub CLI move overlaps managed Git paths."
            );
            movement.verify_ready()?;
            plan.prepared.pending.get_or_insert_with(Changes::new);
            plan.prepared.gh_move = Some(movement);
        }
        Ok(plan)
    }

    fn edit_from(
        &self,
        paths: &Paths,
        current: Revision,
        mut profiles: Profiles,
        observed: &Images,
    ) -> Result<Plan> {
        profiles.share_accounts(&paths.global)?;
        if let Some(archive) = profiles.archive.as_mut()
            && archive.path == crate::profiles::sibling(&paths.global, "-work")?
        {
            archive.path =
                crate::profiles::sibling(&paths.global, ".gitprofilemanager-original-work")?;
        }

        let original = self.original()?;

        let mut user_config = profiles.user_config(original.clone());
        let owned = profiles
            .adopted
            .iter()
            .filter_map(|(root, rule)| (rule.in_place && profiles.has_route(root)).then_some(rule))
            .collect::<Vec<_>>();
        let mut owned_sources = Images::new();
        let mut expected = observed.clone();
        if !owned.is_empty() {
            let Image::File { bytes, .. } = &mut user_config else {
                anyhow::bail!("The original Git config is needed to verify adopted ownership.");
            };
            let git = Git::find()?;
            let entries = git.entries_from_bytes(bytes)?;
            for rule in &owned {
                let live = Image::capture(&rule.file)?;
                rule.verify_ownership(paths, &entries)?;
                if !current.files.contains_key(&rule.file) {
                    ensure!(
                        self.manifest
                            .baseline
                            .get(&rule.file)
                            .is_none_or(|saved| saved == &live),
                        "The adopted source changed since it was last managed: {}",
                        rule.file.display()
                    );
                    expected
                        .entry(rule.file.clone())
                        .or_insert_with(|| live.clone());
                }
                let source = self
                    .manifest
                    .baseline
                    .get(&rule.file)
                    .cloned()
                    .unwrap_or(live);
                ensure!(
                    owned_sources.insert(rule.file.clone(), source).is_none(),
                    "A managed adopted config cannot be shared: {}",
                    rule.file.display()
                );
            }
            if profiles.prefer_profile_config
                && let Some(reordered) = adopt::rules_after_defaults(&git, bytes, &owned)?
            {
                profiles.reconciled_global = Some(reordered.clone());
                *bytes = reordered;
            }
        }
        let mut files =
            profiles.render(paths, &user_config, observed.is_empty(), &owned_sources)?;
        let new_rules = profiles.adopted.iter().filter(|(root, _)| {
            profiles.has_route(root)
                && !(current.profiles.has_route(root)
                    && current.profiles.adopted.contains_key(*root))
        });
        if new_rules.clone().next().is_some() {
            let git = crate::common::git::Git::find()?;

            let discovery = crate::adopt::discover(paths, &git, &user_config, &current.profiles)?;
            for (root, rule) in new_rules {
                let source = if rule.in_place {
                    expected.get(&rule.file)
                } else {
                    files.get(&rule.file)
                };
                ensure!(
                    discovery.candidates.get(root).is_some_and(|candidate| {
                        rule.same_source(&candidate.rule) && source == Some(&candidate.source)
                    }),
                    "The existing rule or author settings changed for {}; reopen setup before adopting.",
                    root.display()
                );
            }
        }
        for (path, image) in &current.files {
            if matches!(image, Image::Directory { .. })
                && (files.keys().any(|child| child.starts_with(path))
                    || profiles.routes().any(|(_, root, _)| root.starts_with(path)))
            {
                files.entry(path.clone()).or_insert_with(|| image.clone());
            }
        }

        self.plan(current, profiles, files, Some(&original), &expected)
    }

    pub fn reconcile(&self, paths: &Paths, git: &Git) -> Result<Option<Reconciliation>> {
        let current = self.current()?;
        let mut observed = Images::new();
        for (path, saved) in &current.files {
            let live = Image::capture(path)?;
            if &live != saved {
                observed.insert(path.clone(), live);
            }
        }
        if observed.is_empty() {
            return Ok(None);
        }
        let mut profiles = current.profiles.clone();
        let mut adopted = Vec::new();

        let mut edits = Vec::new();
        if let Some(live) = observed.get(&paths.global) {
            let imported = reconcile::global(
                paths,
                git,
                &current.files[&paths.global],
                live,
                &profiles.user_config(self.original()?),
                &profiles,
            )
            .context("Cannot reconcile the external change to the global Git config")?;
            profiles.reconciled_global = Some(imported.user_bytes);
            profiles.keep_original_in_place = true;
            profiles.archive = None;

            add_setting_edits(&mut edits, None, imported.edits);
            for (root, candidate) in imported.discovered.candidates {
                let name = candidate.rule.suggested_profile(&paths.global);
                ensure!(
                    !name.is_empty(),
                    "Use a config filename such as .gitconfig-work to name the externally added profile."
                );
                ensure!(
                    !profiles
                        .routes()
                        .any(|(_, existing, _)| existing.starts_with(&root)
                            || root.starts_with(existing)),
                    "The added rule for {} overlaps another managed directory.",
                    root.display()
                );
                profiles
                    .entries
                    .entry(name.to_owned())
                    .or_default()
                    .routes
                    .insert(root.clone(), candidate.rule.route());
                adopted.push((name.to_owned(), root.clone()));
                profiles.adopted.insert(root, candidate.rule);
            }
        }

        let settings_files = current
            .profiles
            .entries
            .iter()
            .filter(|(_, profile)| !profile.settings.is_empty())
            .map(|(name, _)| Ok((crate::profiles::settings_file(&paths.global, name)?, name)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        for (path, live) in observed.iter().filter(|(path, _)| *path != &paths.global) {
            if let Some(name) = settings_files.get(path) {
                let imported = reconcile::profile_settings(git, &current.files[path], live)
                    .with_context(|| {
                        format!("Cannot reconcile the external change to {}", path.display())
                    })?;
                add_setting_edits(&mut edits, Some(name), imported);
                continue;
            }
            let mut changes = Vec::new();
            let mut source = None;
            for (name, root, route) in current.profiles.routes() {
                let adopted = current.profiles.adopted.get(root);
                if adopted.is_some_and(|rule| &rule.file == path) {
                    continue;
                }
                if current.config_file(&paths.global, name, root)? == *path {
                    let imported = reconcile::route(
                        git,
                        &current.profiles.entries[name].route_config(paths, name),
                        &current.files[path],
                        live,
                        route,
                        adopted,
                    )
                    .with_context(|| {
                        format!("Cannot reconcile the external change to {}", path.display())
                    })?;

                    source = Some(name.to_owned());

                    changes.push((root.to_path_buf(), route.clone(), imported));
                }
            }

            let profile = source.with_context(|| format!(
                "No safe move for {}. Adopted configs and managed directories must be reviewed manually.",
                path.display()
            ))?;
            edits.push(Drift::Routes {
                profile,
                file: path.clone(),
                changes,
            });
        }

        Ok(Some(Reconciliation {
            profiles,
            observed,
            adopted,
            edits,
        }))
    }

    pub fn plan_reconciliation(
        &self,
        paths: &Paths,
        git: &Git,
        review: &Reconciliation,

        moves: &BTreeMap<usize, String>,
    ) -> Result<Plan> {
        let current = self.current()?;
        let mut profiles = review.profiles.clone();

        let mut global_keys = Vec::new();
        let mut destinations = BTreeSet::new();
        let mut claimed = BTreeSet::new();
        for (index, edit) in review.edits.iter().enumerate() {
            if !moves.contains_key(&index) {
                keep_edit(&mut profiles, edit)?;

                if let Some(name) = edit.source() {
                    claimed.extend(edit.keys().into_iter().map(|key| (name, key)));
                }
            }
        }
        for (&index, name) in moves {
            let edit = review
                .edits
                .get(index)
                .context("The selected edit does not exist.")?;
            ensure!(
                review
                    .destinations(edit)
                    .any(|destination| destination == name),
                "This Git change cannot be moved to {name}."
            );
            let profile = profiles
                .entries
                .get_mut(name)
                .context("The selected profile is not registered.")?;
            let mut claim = |key: &str| {
                ensure!(
                    claimed.insert((name, key.to_owned())),
                    "More than one change targets the same setting in {name}. Review the changes separately."
                );
                Ok(())
            };
            match edit {
                Drift::Settings {
                    profile: source,
                    edits,
                } => {
                    for edit in edits {
                        claim(&edit.key)?;
                        if source.is_none() {
                            global_keys.push(edit.key.as_str());
                        }
                        move_setting(profile, &edit.key, &edit.values)?;
                    }
                }
                Drift::Routes { changes, .. } => {
                    let (_, before, after) =
                        changes.first().context("No changed route to move.")?;
                    move_route_edit(profile, before, after, claim)?;
                }
            }
            destinations.insert(name.as_str());
        }
        if !global_keys.is_empty() {
            let global = profiles
                .reconciled_global
                .as_mut()
                .context("There is no reconciled global config.")?;
            *global = reconcile::remove_global_settings(git, global, global_keys)?;
        }

        profiles.share_accounts(&paths.global)?;
        for (name, root, _) in current
            .profiles
            .routes()
            .filter(|(name, _, _)| !destinations.contains(name))
        {
            ensure!(
                profiles.config_file(&paths.global, name, root)?
                    == current.config_file(&paths.global, name, root)?,
                "The external changes would regroup the config files for {name}; review them through the profile setup tree first."
            );
        }
        let mut allowed = BTreeSet::new();
        for name in destinations {
            allowed.insert(crate::profiles::settings_file(&paths.global, name)?);
            for (name, root, _) in current
                .profiles
                .routes()
                .filter(|(profile, _, _)| *profile == name)
            {
                allowed.insert(current.config_file(&paths.global, name, root)?);
            }
            for (name, root, _) in profiles.routes().filter(|(profile, _, _)| *profile == name) {
                allowed.insert(profiles.config_file(&paths.global, name, root)?);
            }
        }

        for (name, root, _) in current.profiles.routes() {
            if let Some(overlay) = current.legacy_credential_file(&paths.global, name, root)? {
                allowed.insert(overlay);
                allowed.insert(current.config_file(&paths.global, name, root)?);
            }
        }
        let previous_archive = current
            .profiles
            .archive
            .as_ref()
            .map(|archive| archive.path.clone());
        let plan = self.edit_from(paths, current, profiles, &review.observed)?;
        for (path, _) in plan.changes() {
            ensure!(
                path == &paths.global
                    || review.observed.contains_key(path)
                    || allowed.contains(path)
                    || Some(path) == previous_archive.as_ref(),
                "Reconciling these edits would also change {}; no reconciliation was applied.",
                path.display()
            );
        }
        Ok(plan)
    }

    pub fn installation_migration(
        &self,
        paths: &Paths,
    ) -> Result<Option<(Plan, BTreeSet<PathBuf>)>> {
        let current = self.current()?;
        let mut target = current.clone();

        let replaced = target.rebind_helpers(paths, &self.manifest.baseline)?;
        if replaced.is_empty() {
            return Ok(None);
        }
        let plan = self.plan(current, target.profiles, target.files, None, &Images::new())?;
        Ok(Some((plan, replaced)))
    }

    pub fn rollback_target(
        &self,
        revision: Option<u64>,
        initial: bool,
    ) -> Result<Option<&Revision>> {
        if initial {
            Ok(None)
        } else if let Some(id) = revision {
            self.revisions()
                .find(|revision| revision.id == id)
                .map(Some)
                .context("That revision is not retained. Use `history` or `rollback --initial`.")
        } else {
            Ok(self.revisions().rev().nth(1))
        }
    }

    pub fn rollback(&self, paths: &Paths, revision: Option<u64>, initial: bool) -> Result<Plan> {
        let current = self.current()?;
        ensure!(
            current.id > 0,
            "There are no configuration changes to roll back."
        );
        let mut target = self
            .rollback_target(revision, initial)?
            .cloned()
            .unwrap_or_default();

        if paths::portable_bin(&paths.home, &paths.exe).is_some()
            || paths.exe == Path::new(paths::LEGACY_PACKAGE_EXECUTABLE)
        {
            target.rebind_helpers(paths, &self.manifest.baseline)?;
        }
        self.plan(current, target.profiles, target.files, None, &Images::new())
    }

    fn plan(
        &self,
        current: Revision,
        profiles: Profiles,
        files: Images,
        observed_global: Option<&Image>,

        observed: &Images,
    ) -> Result<Plan> {
        let mut prepared = self.manifest.clone();
        let mut changes = BTreeMap::new();

        let mut unchanged = BTreeMap::new();
        for path in current
            .files
            .keys()
            .chain(files.keys())
            .collect::<BTreeSet<_>>()
        {
            let actual = Image::capture(path)?;

            let adopted = profiles.adopted.values().any(|rule| &rule.file == path);
            let was_adopted = current
                .profiles
                .adopted
                .values()
                .any(|rule| &rule.file == path);
            ensure!(
                !adopted || was_adopted || !current.files.contains_key(path),
                "An adopted include cannot borrow a generated file: {}",
                path.display()
            );

            let known = observed
                .get(path)
                .or_else(|| current.files.get(path))
                .or_else(|| prepared.baseline.get(path))
                .or(observed_global.filter(|_| path == &prepared.global));
            let before = if let Some(known) = known {
                known.clone()
            } else {
                if path != &prepared.global
                    && matches!(files.get(path), Some(Image::File { .. }))
                    && !adopted
                {
                    ensure!(
                        actual == Image::Missing,
                        "Destination already exists: {}",
                        path.display()
                    );
                }
                actual.clone()
            };
            ensure!(
                actual == before,
                "External change detected at {}; run `gpm setup --preview` to review reconciliation before continuing.",
                path.display()
            );
            let after = files
                .get(path)
                .or_else(|| prepared.baseline.get(path))
                .cloned()
                .unwrap_or_default();

            let owned = profiles
                .adopted
                .values()
                .chain(current.profiles.adopted.values())
                .any(|rule| rule.in_place && &rule.file == path);
            ensure!(
                owned || !(adopted || was_adopted) || before == after,
                "A borrowed include file must not be changed: {}",
                path.display()
            );

            if before != after || files.contains_key(path) {
                prepared
                    .baseline
                    .entry(path.clone())
                    .or_insert_with(|| before.clone());
            }
            if before != after {
                changes.insert(path.clone(), Change { before, after });
            } else if files.contains_key(path) {
                unchanged.insert(path.clone(), before);
            }
        }
        let retained_directories = keep_nonempty(&mut changes)?;
        if current.profiles != profiles || current.files != files || !changes.is_empty() {
            prepared.revisions.push(Revision {
                id: current
                    .id
                    .checked_add(1)
                    .context("Revision counter exhausted")?,
                profiles,
                files,
            });
            prepared.pending = Some(changes);
        }
        Ok(Plan {
            base: self.manifest.clone(),
            prepared,
            unchanged,
            retained_directories,
        })
    }

    pub fn commit(self, mut plan: Plan) -> Result<()> {
        if plan.prepared.pending.is_none() {
            return Ok(());
        }
        let _lock = lock(&self.directory)?;
        let current = read(&self.directory, &self.manifest.global)?;
        ensure!(
            current == plan.base,
            "Another process changed the manifest; review the plan again."
        );
        for (path, change) in plan.changes() {
            ensure!(
                Image::capture(path)? == change.before,
                "Path changed since preview: {}",
                path.display()
            );
        }

        for (path, expected) in &plan.unchanged {
            ensure!(
                Image::capture(path)? == *expected,
                "Path changed since preview: {}",
                path.display()
            );
        }

        if let Some(movement) = &plan.prepared.gh_move {
            movement.verify_ready()?;
        }
        persist(&self.directory, &mut plan.prepared, true)?;
        finish(&self.directory, plan.prepared)
            .context("The transaction may be partially applied. Run `recover --preview` before making other changes.")
    }

    pub fn recovery(&self) -> Result<&Changes> {
        self.manifest
            .pending
            .as_ref()
            .context("There is no interrupted transaction.")
    }

    pub fn recovery_gh_move(&self) -> Option<&ConfigMove> {
        self.manifest.gh_move.as_ref()
    }

    pub fn recover(self) -> Result<()> {
        self.recovery()?;
        let _lock = lock(&self.directory)?;
        ensure!(
            read(&self.directory, &self.manifest.global)? == self.manifest,
            "The transaction changed since preview. Inspect it again."
        );
        finish(&self.directory, self.manifest)
    }

    pub fn verify(&self) -> Result<()> {
        if let Some(path) = self.current()?.first_changed_path()? {
            anyhow::bail!(
                "Managed path did not verify: {}. Run `gpm setup --preview` to review reconciliation.",
                path.display()
            );
        }
        Ok(())
    }
}

impl Plan {
    pub fn changes(&self) -> impl Iterator<Item = (&PathBuf, &Change)> {
        self.prepared
            .pending
            .iter()
            .flat_map(|changes| changes.iter())
    }

    pub fn summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(revision) = self.prepared.revisions.last()
            && self.prepared.pending.is_some()
            && self
                .base
                .revisions
                .last()
                .is_none_or(|last| last.id != revision.id)
        {
            lines.push(format!("Proposed revision: {}", revision.id));
            if self.changes().next().is_none() {
                lines.push("  Save profile state only; no Git files will change.".into());
            }
        }
        for (path, change) in self.changes() {
            lines.push(format!(
                "  {} {}",
                change.after.operation(&change.before),
                path.display()
            ));
        }
        for dir in &self.retained_directories {
            lines.push(format!("  keep nonempty directory {}", dir.display()));
        }
        if let Some(movement) = &self.prepared.gh_move {
            lines.extend(movement.summary());
        }
        lines
    }

    pub fn is_empty(&self) -> bool {
        self.prepared.pending.is_none()
    }
}

fn keep_nonempty(changes: &mut Changes) -> Result<Vec<PathBuf>> {
    let mut directories = changes
        .iter()
        .filter_map(|(path, change)| {
            matches!(
                (&change.before, &change.after),
                (Image::Directory { .. }, Image::Missing)
            )
            .then_some(path.clone())
        })
        .collect::<Vec<_>>();
    directories.sort_by_key(|path| Reverse(path.components().count()));
    let mut kept = Vec::new();
    for path in directories {
        for child in fs::read_dir(&path)? {
            let child = child?.path();
            if changes
                .get(&child)
                .is_none_or(|change| change.after != Image::Missing)
            {
                changes.remove(&path);
                kept.push(path);
                break;
            }
        }
    }
    Ok(kept)
}

fn read(directory: &Path, global: &Path) -> Result<Manifest> {
    if !private_directory(directory)? {
        return Ok(Manifest::new(global));
    }
    let path = directory.join(MANIFEST);
    match Image::capture(&path)? {
        Image::Missing => Ok(Manifest::new(global)),
        Image::File { mode: 0o600, bytes } => {
            let manifest: Manifest =
                serde_json::from_slice(&bytes).context("Read the versioned state manifest")?;
            ensure!(
                manifest.schema == SCHEMA,
                "Unsupported state schema: {}",
                manifest.schema
            );
            ensure!(
                manifest.global == global,
                "This state directory belongs to another global Git config."
            );
            ensure!(
                manifest.ledger.total_bytes == bytes.len() as u64,
                "Manifest size ledger does not match the state on disk."
            );
            Ok(manifest)
        }
        _ => anyhow::bail!(
            "State manifest must be a private regular file: {}",
            path.display()
        ),
    }
}

fn private_directory(directory: &Path) -> Result<bool> {
    files::require_regular_ancestors(directory)?;
    match fs::symlink_metadata(directory) {
        Ok(metadata) => {
            ensure!(
                metadata.is_dir() && metadata.permissions().mode() & 0o777 == 0o700,
                "State directory must be private (mode 0700): {}",
                directory.display()
            );
            Ok(true)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).context("Inspect state directory"),
    }
}

struct StateLock(File);

impl Drop for StateLock {
    fn drop(&mut self) {
        // A forked child can still hold the descriptor until it execs.
        if let Err(error) = self.0.unlock() {
            eprintln!(
                "{} Could not release the GitProfileManager state lock: {error}",
                Tone::Warning.stderr("Warning:")
            );
        }
    }
}

fn lock(directory: &Path) -> Result<StateLock> {
    if !private_directory(directory)? {
        let mut parents = Images::new();
        files::missing_parents(directory, &mut parents)?;
        for parent in parents.keys() {
            if !parent.exists() {
                files::make_directory(parent, 0o700)?;
            }
        }
        if !directory.exists() {
            files::make_directory(directory, 0o700)?;
        }
        ensure!(
            private_directory(directory)?,
            "State directory could not be created."
        );
    }
    let path = directory.join("lock");
    match Image::capture(&path)? {
        Image::Missing | Image::File { mode: 0o600, .. } => {}
        _ => anyhow::bail!("Unsafe state lock: {}", path.display()),
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.try_lock()
        .context("Another process is updating GitProfileManager state.")?;

    let guard = StateLock(file);
    let staged = directory.join(STAGING);
    match Image::capture(&staged)? {
        Image::Missing => {}
        Image::File { .. } => {
            fs::remove_file(staged).context("Remove interrupted manifest staging file")?
        }
        _ => anyhow::bail!("Unexpected manifest staging path."),
    }
    Ok(guard)
}

fn persist(directory: &Path, manifest: &mut Manifest, reserve_finish: bool) -> Result<()> {
    let path = directory.join(MANIFEST);
    let old_len = match fs::metadata(&path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == ErrorKind::NotFound => 0,
        Err(error) => return Err(error).context("Inspect state size before persisting"),
    };
    let bytes = fit(manifest, old_len, STATE_LIMIT, reserve_finish)?;
    let staged = directory.join(STAGING);
    let mut file = files::create_private(&staged)?;
    files::write_file(&mut file, 0o600, &bytes)?;
    fs::rename(staged, &path).context("Commit state manifest")?;
    files::sync_parent(&path)?;
    Ok(())
}

fn fit(manifest: &mut Manifest, old_len: u64, limit: u64, reserve_finish: bool) -> Result<Vec<u8>> {
    loop {
        let bytes = manifest.encode()?;
        let new_len = bytes.len() as u64;
        if old_len + new_len < limit && (!reserve_finish || new_len * 2 < limit) {
            return Ok(bytes);
        }
        ensure!(
            manifest.revisions.len() > 1,
            "Protected baseline and current transaction cannot fit below the exclusive state limit."
        );
        manifest.revisions.remove(0);
    }
}

fn finish(directory: &Path, mut manifest: Manifest) -> Result<()> {
    let changes = manifest
        .pending
        .take()
        .context("No transaction to recover")?;
    let mut ordered: Vec<_> = changes.iter().collect();
    ordered.sort_by_key(|(path, change)| {
        let depth = path.components().count();
        match (&change.before, &change.after) {
            (_, Image::Directory { .. }) => (0, depth),
            _ if **path == manifest.global => (2, depth),
            (_, Image::File { .. }) => (1, depth),
            (Image::Directory { .. }, Image::Missing) => (4, usize::MAX - depth),
            (_, Image::Missing) => (3, depth),
        }
    });
    for (path, change) in &ordered {
        let actual = Image::capture(path)?;
        ensure!(
            actual == change.before || actual == change.after,
            "Transaction conflict at {}; the tool will not overwrite it.",
            path.display()
        );
    }

    if let Some(movement) = &manifest.gh_move {
        movement.pending()?;
    }
    for (path, change) in ordered {
        files::apply(path, change)?;
    }
    if let Some(movement) = manifest.gh_move.take() {
        movement.apply()?;
    }
    persist(directory, &mut manifest, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::profiles::{Profile, Route};
    use std::process::Command;
    use tempfile::TempDir;

    struct Fixture {
        _sandbox: TempDir,
        paths: Paths,
        work: PathBuf,
        original: Vec<u8>,
    }

    impl Fixture {
        fn new() -> Result<Self> {
            let sandbox = tempfile::tempdir()?;
            let home = sandbox.path().canonicalize()?;
            let paths = Paths {
                global: home.join(".gitconfig"),
                state: home.join("state"),
                exe: home.join("gitprofilemanager"),
                home,
            };
            let original = b"# existing configuration\n[include]\n\tpath = original.inc\n".to_vec();
            fs::write(&paths.global, &original)?;
            fs::write(
                paths.home.join("original.inc"),
                "[user]\n\tname = Outside\n\temail = outside@example.com\n",
            )?;
            let work = paths.home.join("work [example]");
            Ok(Self {
                _sandbox: sandbox,
                paths,
                work,
                original,
            })
        }

        fn profiles(&self) -> Profiles {
            let route = Route {
                identity: None,
                name: "Work Name".into(),
                email: "work@example.com".into(),
                accounts: BTreeMap::new(),

                settings: BTreeMap::new(),
            };
            Profiles {
                entries: BTreeMap::from([(
                    "work".into(),
                    Profile {
                        routes: BTreeMap::from([(self.work.clone(), route)]),

                        ..Profile::default()
                    },
                )]),
                archive: Some(crate::profiles::Archive {
                    path: self.paths.home.join(".gitconfig-original"),
                    work_only: false,
                }),

                keep_original_in_place: false,
                adopted: BTreeMap::new(),

                reconciled_global: None,
                prefer_profile_config: false,
            }
        }

        fn git(&self, repository: &Path, args: &[&str]) -> Result<String> {
            let result = Command::new("git")
                .env_clear()
                .env(
                    "PATH",
                    std::env::var_os("PATH").unwrap_or("/usr/bin:/bin".into()),
                )
                .env("HOME", &self.paths.home)
                .env("GIT_CONFIG_GLOBAL", &self.paths.global)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(repository)
                .args(args)
                .output()?;
            ensure!(
                result.status.success(),
                "Test git failed: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            Ok(String::from_utf8(result.stdout)?.trim().to_owned())
        }
    }

    #[test]
    fn migrating_an_install_rebinds_all_managed_helpers_and_keeps_history_usable() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let old_bin = fixture.paths.home.join("old bin's/bin");
        fs::create_dir_all(&old_bin)?;
        let old_exe = old_bin.join("gpm");
        fs::write(&old_exe, b"old installation")?;
        fixture.paths.exe = old_exe.clone();
        let mut profiles = fixture.profiles();
        let work = profiles.entries.get_mut("work").unwrap();
        work.gh_isolated = true;
        let work_route = work.routes.get_mut(&fixture.work).unwrap();
        work_route.accounts.insert(
            "github.com".into(),
            crate::profiles::Account {
                user: "work-user".into(),
                method: crate::profiles::Method::Gh,
            },
        );
        let personal_root = fixture.paths.home.join("personal");
        let mut personal_route = work_route.clone();
        personal_route.accounts.get_mut("github.com").unwrap().user = "personal-user".into();
        profiles.entries.insert(
            "personal".into(),
            Profile {
                routes: BTreeMap::from([(personal_root.clone(), personal_route)]),
                ..Profile::default()
            },
        );

        let store = Store::load(&fixture.paths)?;
        let plan = store.edit(&fixture.paths, profiles.clone())?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        let old = store.current()?;
        let work_file = old.config_file(&fixture.paths.global, "work", &fixture.work)?;
        let personal_file = old.config_file(&fixture.paths.global, "personal", &personal_root)?;
        let original_global = fs::read(&fixture.paths.global)?;
        let original_manifest = fs::read(fixture.paths.state.join(MANIFEST))?;
        let launcher_dir = fixture.paths.state.join("gitprofilemanager-gh-bin");
        files::make_directory(&launcher_dir, 0o700)?;
        let launcher = launcher_dir.join("gh");
        std::os::unix::fs::symlink(&old_exe, &launcher)?;

        let new_bin = fixture.paths.home.join(".local/bin");
        fs::create_dir_all(&new_bin)?;
        fixture.paths.exe = new_bin.join("gpm");
        fs::write(&fixture.paths.exe, b"new installation")?;

        crate::ui::Ui::run(true, &[], |ui| {
            crate::install_path::migrate(ui, &fixture.paths, store, true)
        })?;

        assert_eq!(
            fs::read(fixture.paths.state.join(MANIFEST))?,
            original_manifest
        );
        assert_eq!(fs::read_link(&launcher)?, old_exe);

        let saved = fs::read(&personal_file)?;
        fs::write(&personal_file, [&saved[..], b"# user's edit\n"].concat())?;
        let store = Store::load(&fixture.paths)?;

        let rejected = crate::ui::Ui::run(true, &[], |ui| {
            crate::install_path::migrate(ui, &fixture.paths, store, false)
        })
        .unwrap_err();
        assert!(rejected.to_string().contains("External change"));
        assert_eq!(fs::read_link(&launcher)?, old_exe);
        fs::write(&personal_file, saved)?;

        let store = Store::load(&fixture.paths)?;

        crate::ui::Ui::run(true, &[], |ui| {
            crate::install_path::migrate(ui, &fixture.paths, store, false)
        })?;
        let store = Store::load(&fixture.paths)?;
        store.verify()?;
        assert_eq!(store.current()?.profiles, profiles);
        assert_eq!(store.revisions().next(), Some(&old));
        assert_eq!(fs::read(&fixture.paths.global)?, original_global);
        assert_eq!(fs::read(&old_exe)?, b"old installation");
        assert_eq!(fs::read_link(&launcher)?, fixture.paths.exe);
        assert!(store.installation_migration(&fixture.paths)?.is_none());

        let installed_revision = store.current()?.id;
        let mut changed_profile = profiles.clone();

        changed_profile
            .entries
            .get_mut("work")
            .unwrap()
            .default_branch = Some("next".into());
        let plan = store.edit(&fixture.paths, changed_profile)?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        let plan = store.rollback(&fixture.paths, Some(old.id), false)?;
        store.commit(plan)?;
        let history = Store::load(&fixture.paths)?;

        assert!(
            history
                .revisions()
                .any(|revision| revision.id == installed_revision)
        );
        assert_eq!(history.current()?.profiles, profiles);
        for (profile, file) in [("work", work_file), ("personal", personal_file)] {
            let helper = fixture.git(
                &fixture.paths.home,
                &[
                    "config",
                    "--file",
                    paths::text(&file)?,
                    "--get",
                    "credential.https://github.com.helper",
                ],
            )?;
            assert!(
                helper.starts_with(&format!(
                    "!{} credential-helper 'github.com' '{profile}-user'",
                    process::shell_word(paths::text(&fixture.paths.exe)?),
                )),
                "{helper}"
            );
            assert_eq!(helper.contains("--gh-config-dir"), profile == "work");
        }
        Ok(())
    }

    #[test]
    fn setup_moves_the_gh_directory_without_recording_its_contents_and_can_recover() -> Result<()> {
        let fixture = Fixture::new()?;
        let source = fixture.paths.home.join("gh-global");
        fs::create_dir(&source)?;
        let original =
            b"github.com:\n    user: work\n    oauth_token: synthetic-value-not-for-the-manifest\n";
        fs::write(source.join("hosts.yml"), original)?;
        let mut profiles = fixture.profiles();
        let profile = profiles.entries.get_mut("work").unwrap();
        profile.gh_isolated = true;
        profile
            .routes
            .get_mut(&fixture.work)
            .unwrap()
            .accounts
            .insert(
                "github.com".into(),
                crate::profiles::Account {
                    user: "work".into(),
                    method: crate::profiles::Method::Gh,
                },
            );
        let target = crate::gh_cli::profile_dir(&fixture.paths, "work");
        let store = Store::load(&fixture.paths)?;
        let movement = ConfigMove::prepare(&fixture.paths, &source, "work")?;
        let plan = store.edit_with_gh(&fixture.paths, profiles.clone(), Some(movement.clone()))?;
        assert_eq!(fs::read(source.join("hosts.yml"))?, original);
        assert!(!target.exists());
        assert!(!fixture.paths.state.exists());

        fs::write(source.join("config.yml"), b"editor: test\n")?;
        let error = store.commit(plan).unwrap_err();
        assert!(error.to_string().contains("changed since review"));
        assert_eq!(fs::read(&fixture.paths.global)?, fixture.original);
        assert!(!target.exists());

        let movement = ConfigMove::prepare(&fixture.paths, &source, "work")?;
        let store = Store::load(&fixture.paths)?;
        let mut plan = store.edit_with_gh(&fixture.paths, profiles, Some(movement.clone()))?;

        let parent = target.parent().unwrap();
        files::make_directory(parent, 0o700)?;
        files::make_directory(&target, 0o700)?;
        assert!(
            movement
                .apply()
                .unwrap_err()
                .to_string()
                .contains("changed since review")
        );
        assert_eq!(fs::read(source.join("hosts.yml"))?, original);
        fs::remove_dir(&target)?;
        persist(&fixture.paths.state, &mut plan.prepared, true)?;
        movement.apply()?;
        assert!(!source.exists());
        assert_eq!(fs::read(target.join("hosts.yml"))?, original);
        fs::create_dir(&source)?;
        fs::write(source.join("hosts.yml"), b"github.com:\n    user: global\n")?;
        Store::load(&fixture.paths)?.recover()?;
        let store = Store::load(&fixture.paths)?;
        store.verify()?;
        assert_eq!(
            fs::read(source.join("hosts.yml"))?,
            b"github.com:\n    user: global\n"
        );
        assert_eq!(fs::read(target.join("config.yml"))?, b"editor: test\n");
        let manifest = fs::read_to_string(fixture.paths.state.join(MANIFEST))?;
        assert!(!manifest.contains("synthetic-value-not-for-the-manifest"));
        let repository = fixture.work.join("repo");
        fs::create_dir(&repository)?;
        fixture.git(&repository, &["init", "-q"])?;
        let helper = fixture.git(
            &repository,
            &["config", "credential.https://github.com.helper"],
        )?;
        assert!(helper.contains("--gh-config-dir"));
        assert!(helper.contains(target.to_str().context("test config path")?));
        Ok(())
    }

    #[test]
    fn setup_and_initial_rollback_preserve_existing_config_and_repositories() -> Result<()> {
        let fixture = Fixture::new()?;
        let store = Store::load(&fixture.paths)?;
        let profiles = fixture.profiles();
        let plan = store.edit(&fixture.paths, profiles.clone())?;
        assert_eq!(fs::read(&fixture.paths.global)?, fixture.original);
        assert!(!fixture.paths.state.exists());
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        assert!(store.edit(&fixture.paths, profiles)?.is_empty());
        let repo = fixture.work.join("repo");
        fs::create_dir(&repo)?;
        fixture.git(&repo, &["init", "-q"])?;
        assert_eq!(
            fixture.git(&repo, &["config", "user.email"])?,
            "work@example.com"
        );
        let outside = fixture.paths.home.join("outside");
        fs::create_dir(&outside)?;
        fixture.git(&outside, &["init", "-q"])?;
        assert_eq!(
            fixture.git(&outside, &["config", "user.email"])?,
            "outside@example.com"
        );
        fixture.git(
            &repo,
            &["config", "--local", "user.email", "local@example.com"],
        )?;
        assert_eq!(
            fixture.git(&repo, &["config", "user.email"])?,
            "local@example.com"
        );

        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, fixture.original);
        assert!(repo.join(".git").is_dir());
        assert!(!fixture.paths.home.join(".gitconfig-original").exists());
        Ok(())
    }

    #[test]
    fn shared_identity_files_preserve_directory_overrides_and_rollback() -> Result<()> {
        let fixture = Fixture::new()?;
        let mut profiles = fixture.profiles();
        let primary = profiles.entries["work"].routes[&fixture.work].clone();
        let account = crate::profiles::Account {
            user: "first-account".into(),
            method: crate::profiles::Method::Keychain,
        };
        let other = fixture.paths.home.join("other");
        let exception = fixture.work.join("exception");
        let alternative = fixture.paths.home.join("alternative");
        let routes = &mut profiles.entries.get_mut("work").unwrap().routes;
        routes
            .get_mut(&fixture.work)
            .unwrap()
            .accounts
            .insert("github.com".into(), account.clone());
        let mut shared = primary.clone();
        shared.accounts.insert("gitlab.com".into(), account.clone());
        routes.insert(other.clone(), shared);
        let mut conflict = primary.clone();
        conflict.accounts.insert(
            "github.com".into(),
            crate::profiles::Account {
                user: "second-account".into(),
                ..account
            },
        );
        routes.insert(exception.clone(), conflict);
        let mut named = primary;
        named.identity = Some("consulting".into());
        named.email = "consulting@example.com".into();
        routes.insert(alternative.clone(), named);
        let main_file = fixture.paths.home.join(".gitconfig-work");
        assert_eq!(
            profiles.config_file(&fixture.paths.global, "work", &fixture.work)?,
            main_file
        );
        assert_eq!(
            profiles.config_file(&fixture.paths.global, "work", &other)?,
            main_file
        );
        assert_ne!(
            profiles.config_file(&fixture.paths.global, "work", &exception)?,
            main_file
        );
        assert_eq!(
            profiles.config_file(&fixture.paths.global, "work", &alternative)?,
            fixture.paths.home.join(".gitconfig-work.consulting")
        );
        let store = Store::load(&fixture.paths)?;

        let plan = store.edit(&fixture.paths, profiles.clone())?;
        store.commit(plan)?;
        for root in [&fixture.work, &other, &exception, &alternative] {
            fixture.git(root, &["init", "-q"])?;
        }
        assert_eq!(
            fixture.git(
                &other,
                &["config", "credential.https://github.com.username"]
            )?,
            "first-account"
        );
        assert_eq!(
            fixture.git(
                &fixture.work,
                &["config", "credential.https://gitlab.com.username"]
            )?,
            "first-account"
        );
        assert_eq!(
            fixture.git(
                &exception,
                &["config", "credential.https://github.com.username"]
            )?,
            "second-account"
        );
        assert_eq!(
            fixture.git(&alternative, &["config", "user.email"])?,
            "consulting@example.com"
        );
        let store = Store::load(&fixture.paths)?;
        assert!(store.edit(&fixture.paths, profiles)?.is_empty());

        let saved = store.current()?;
        assert!(
            saved.profiles.entries["work"].routes[&other]
                .accounts
                .contains_key("github.com")
        );
        assert!(
            saved.profiles.entries["work"].routes[&fixture.work]
                .accounts
                .contains_key("gitlab.com")
        );
        assert_eq!(
            saved.config_file(&fixture.paths.global, "work", &other)?,
            main_file
        );

        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, fixture.original);
        assert!(!main_file.exists());
        assert!(exception.join(".git").exists());
        Ok(())
    }

    #[test]
    fn setup_migrates_legacy_files_and_work_archive_without_losing_baseline() -> Result<()> {
        let fixture = Fixture::new()?;
        let mut profiles = fixture.profiles();
        profiles.archive.as_mut().unwrap().path = fixture.paths.home.join(".gitconfig-work");
        profiles.archive.as_mut().unwrap().work_only = true;
        let legacy = crate::profiles::route_file(&fixture.paths.global, "work", 0)?;
        // Construct a pre-upgrade revision using the old renderer's layout.
        let mut legacy_profiles = profiles.clone();
        legacy_profiles.archive.as_mut().unwrap().path =
            fixture.paths.home.join(".gitconfig-original");

        let mut files = legacy_profiles.render(
            &fixture.paths,
            &Store::load(&fixture.paths)?.original()?,
            true,
            &Images::new(),
        )?;
        let generated = files
            .remove(&fixture.paths.home.join(".gitconfig-work"))
            .unwrap();
        files.insert(legacy.clone(), generated);
        let archive = profiles.archive.as_ref().unwrap();
        files.remove(&fixture.paths.home.join(".gitconfig-original"));
        files.insert(
            archive.path.clone(),
            Store::load(&fixture.paths)?.original()?,
        );
        files.insert(
            fixture.paths.global.clone(),
            Image::config(format!(
                "{}{}{}",
                crate::profiles::MANAGED_HEADER,
                crate::common::git::conditional(&fixture.work, &archive.path)?,
                crate::common::git::conditional(&fixture.work, &legacy)?
            )),
        );
        crate::common::files::missing_parents(&legacy, &mut files)?;
        let store = Store::load(&fixture.paths)?;

        let plan = store.plan(
            store.current()?,
            profiles.clone(),
            files,
            None,
            &Images::new(),
        )?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;

        assert_eq!(
            store
                .current()?
                .config_file(&fixture.paths.global, "work", &fixture.work)?,
            legacy
        );

        let before_global = fs::read(&fixture.paths.global)?;
        let before_manifest = fs::read(fixture.paths.state.join(MANIFEST))?;
        crate::app::run(
            &fixture.paths,
            crate::Operation::Setup {
                profile: "work".into(),
                preview: true,
                migrate: true,
            },
            true,
            &[],
            false,
        )?;
        assert_eq!(fs::read(&fixture.paths.global)?, before_global);
        assert_eq!(
            fs::read(fixture.paths.state.join(MANIFEST))?,
            before_manifest
        );
        assert!(legacy.exists());

        fs::write(&fixture.paths.global, b"# external change\n")?;
        let blocked = crate::app::run(
            &fixture.paths,
            crate::Operation::Setup {
                profile: "work".into(),
                preview: true,
                migrate: true,
            },
            true,
            &[],
            false,
        )
        .unwrap_err();

        assert!(format!("{blocked:#}").contains("work-only archive"));
        assert_eq!(fs::read(&fixture.paths.global)?, b"# external change\n");
        assert_eq!(
            fs::read(fixture.paths.state.join(MANIFEST))?,
            before_manifest
        );
        fs::write(&fixture.paths.global, before_global)?;
        let plan = store.edit(&fixture.paths, profiles)?;
        store.commit(plan)?;
        assert!(!legacy.exists());
        assert_eq!(
            fs::read(
                fixture
                    .paths
                    .home
                    .join(".gitconfig.gitprofilemanager-original-work")
            )?,
            fixture.original
        );
        fixture.git(&fixture.work, &["init", "-q"])?;
        assert_eq!(
            fixture.git(&fixture.work, &["config", "user.email"])?,
            "work@example.com"
        );

        let migrated_manifest = fs::read(fixture.paths.state.join(MANIFEST))?;
        crate::app::run(
            &fixture.paths,
            crate::Operation::Setup {
                profile: "work".into(),
                preview: false,
                migrate: true,
            },
            true,
            &[],
            false,
        )?;
        assert_eq!(
            fs::read(fixture.paths.state.join(MANIFEST))?,
            migrated_manifest
        );
        let store = Store::load(&fixture.paths)?;

        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, fixture.original);
        assert!(!fixture.paths.home.join(".gitconfig-work").exists());
        Ok(())
    }

    #[test]
    fn existing_gitdir_rules_can_stay_in_place_and_roll_back() -> Result<()> {
        use crate::{common::git::Git, setup::Reconciliation};

        let fixture = Fixture::new()?;

        let original = b"\xef\xbb\xbf# Existing hand-written rules\r\n[IncludeIf \"gitdir/i:./manual/\"]\r\n\tpath = original.inc";
        fs::write(&fixture.paths.global, original)?;
        let manual = fixture.paths.home.join("MANUAL/repo");
        fs::create_dir_all(&manual)?;
        fixture.git(&manual, &["init", "-q"])?;
        let git = Git::find()?;
        let store = Store::load(&fixture.paths)?;
        let status =
            Reconciliation::inspect(&fixture.paths, &git, &store, &store.current()?.profiles)?;
        assert!(matches!(status, Reconciliation::New { has_gitdir: true }));

        let archived = fixture.profiles();
        let archive = archived.archive.as_ref().unwrap().path.clone();
        let plan = store.edit(&fixture.paths, archived)?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        let mut inline = store.current()?.profiles;
        assert!(matches!(
            Reconciliation::inspect(&fixture.paths, &git, &store, &inline)?,
            Reconciliation::ArchivedGitdir
        ));
        inline.archive = None;
        inline.keep_original_in_place = true;
        let plan = store.edit(&fixture.paths, inline)?;
        assert_eq!(fs::read(&archive)?, original);
        store.commit(plan)?;
        assert!(!archive.exists());

        let active = fs::read(&fixture.paths.global)?;
        assert!(
            active.starts_with(
                &[
                    &original[..3],
                    crate::profiles::MANAGED_HEADER.as_bytes(),
                    &original[3..],
                ]
                .concat()
            )
        );
        assert!(crate::profiles::has_managed_header(&active));
        assert_eq!(
            fixture.git(&manual, &["config", "user.email"])?,
            "outside@example.com"
        );
        fixture.git(&fixture.work, &["init", "-q"])?;
        assert_eq!(
            fixture.git(&fixture.work, &["config", "user.email"])?,
            "work@example.com"
        );

        let store = Store::load(&fixture.paths)?;

        let plan = store.rollback(&fixture.paths, Some(1), false)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&archive)?, original);
        let store = Store::load(&fixture.paths)?;

        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, original);
        assert!(manual.join(".git").exists());
        Ok(())
    }

    fn manual_work(fixture: &Fixture) -> Result<(PathBuf, PathBuf, Image)> {
        let root = fixture.paths.home.join("manual");
        let file = fixture.paths.home.join(".gitconfig-work");
        fs::write(
            &fixture.paths.global,
            b"# handwritten\n[includeIf \"gitdir:./manual/\"]\n\tpath = .gitconfig-work\n",
        )?;
        fs::write(
            &file,
            b"[user]\n\tname = Existing Author\n\temail = existing@example.test\n[credential]\n\thelper = osxkeychain\n[init]\n\tdefaultBranch = trunk\n",
        )?;
        let original = Image::capture(&file)?;
        Ok((root, file, original))
    }

    fn adopt_work(fixture: &Fixture, store: &Store, root: &Path) -> Result<Profiles> {
        let mut desired = store.current()?.profiles;
        let git = crate::common::git::Git::find()?;
        let discovered =
            crate::adopt::discover(&fixture.paths, &git, &store.original()?, &desired)?;
        let rule = discovered.candidates[root].rule.clone();
        desired.entries.insert(
            "work".into(),
            Profile {
                routes: BTreeMap::from([(root.to_path_buf(), rule.route())]),

                ..Profile::default()
            },
        );
        desired.adopted.insert(root.to_path_buf(), rule);
        desired.archive = None;
        desired.keep_original_in_place = true;
        Ok(desired)
    }

    #[test]
    fn preferred_in_place_profile_wins_with_global_fallback() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let (root, adopted_file, original) = manual_work(&fixture)?;
        let fallbacks = b"[user]\n\tname = Global Author\n[core]\n\teditor = global-editor\n[credential \"https://github.com\"]\n\tusername = global-user\n\thelper = \"\"\n\thelper = !global-helper\n[credential \"https://github.example\"]\n\thelper = \"\"\n\thelper = !enterprise-helper\n";
        let original_global = [fs::read(&fixture.paths.global)?.as_slice(), fallbacks].concat();
        fs::write(&fixture.paths.global, &original_global)?;
        let store = Store::load(&fixture.paths)?;
        let mut desired = adopt_work(&fixture, &store, &root)?;
        desired.adopted.get_mut(&root).unwrap().in_place = true;
        desired
            .entries
            .get_mut("work")
            .unwrap()
            .routes
            .get_mut(&root)
            .unwrap()
            .accounts
            .insert(
                "github.com".into(),
                crate::profiles::Account {
                    user: "profile-user".into(),
                    method: crate::profiles::Method::Gh,
                },
            );
        desired.entries.insert(
            "personal".into(),
            fixture.profiles().entries.remove("work").unwrap(),
        );
        let plan = store.edit(&fixture.paths, desired.clone())?;
        store.commit(plan)?;
        let outside = fixture.paths.home.join("outside");
        fs::create_dir(&outside)?;
        for dir in [&root, &fixture.work, &outside] {
            fixture.git(dir, &["init", "-q"])?;
        }
        let helper = |fixture: &Fixture, dir: &Path| -> Result<String> {
            let entries = fixture.git(
                dir,
                &[
                    "config",
                    "--get-all",
                    "credential.https://github.com.helper",
                ],
            )?;
            Ok(entries
                .rsplit_once("\n\n")
                .map_or(entries.as_str(), |(_, active)| active)
                .to_owned())
        };
        assert_eq!(helper(&fixture, &root)?, "!global-helper");
        assert_eq!(
            fixture.git(&root, &["config", "user.name"])?,
            "Global Author"
        );

        let store = Store::load(&fixture.paths)?;
        let previous = store.current()?;
        let before = fs::read(&fixture.paths.global)?;
        let before_profile = Image::capture(&adopted_file)?;
        desired.prefer_profile_config = true;
        let plan = store.edit(&fixture.paths, desired)?;
        assert_eq!(fs::read(&fixture.paths.global)?, before);
        assert_eq!(Image::capture(&adopted_file)?, before_profile);
        store.commit(plan)?;

        let global = fs::read(&fixture.paths.global)?;
        assert!(
            global
                .windows(fallbacks.len())
                .any(|bytes| bytes == fallbacks)
        );
        let git = Git::find()?;
        assert_eq!(
            git.entries_from_bytes(&global)?
                .iter()
                .filter(|(_, value)| value == b".gitconfig-work")
                .count(),
            1
        );
        let legacy = fixture
            .paths
            .home
            .join(".gitconfig.gitprofilemanager-credentials-work.0");
        assert_eq!(Image::capture(&legacy)?, Image::Missing);
        assert_eq!(Image::capture(&adopted_file)?, before_profile);
        let active = helper(&fixture, &root)?;
        assert!(active.contains(" credential-helper 'github.com' 'profile-user'"));
        assert!(!active.contains("!global-helper"));
        assert_eq!(
            fixture.git(&root, &["config", "user.name"])?,
            "Existing Author"
        );
        assert_eq!(
            fixture.git(&root, &["config", "core.editor"])?,
            "global-editor"
        );
        assert_eq!(
            fixture.git(&outside, &["config", "user.name"])?,
            "Global Author"
        );
        assert_eq!(
            fixture.git(&root, &["config", "credential.https://github.com.username"])?,
            "profile-user"
        );
        for dir in [&fixture.work, &outside] {
            assert_eq!(helper(&fixture, dir)?, "!global-helper");
        }
        assert_eq!(
            fixture.git(
                &root,
                &["config", "credential.https://github.example.helper"]
            )?,
            "!enterprise-helper"
        );

        let store = Store::load(&fixture.paths)?;
        let current = store.current()?;
        assert!(
            store
                .edit(&fixture.paths, current.profiles.clone())?
                .is_empty()
        );
        let mut keep_order = current.profiles;
        keep_order.prefer_profile_config = false;
        assert!(
            store
                .edit(&fixture.paths, keep_order)?
                .changes()
                .next()
                .is_none()
        );
        let edit = b"\n[user]\n\tname = Updated Global Author\n";
        let global_edit = [global.as_slice(), edit].concat();
        fs::write(&fixture.paths.global, &global_edit)?;
        assert_eq!(
            fixture.git(&root, &["config", "user.name"])?,
            "Updated Global Author"
        );
        let review = store.reconcile(&fixture.paths, &git)?.unwrap();
        let plan = store.plan_reconciliation(&fixture.paths, &git, &review, &BTreeMap::new())?;
        assert_eq!(fs::read(&fixture.paths.global)?, global_edit);
        store.commit(plan)?;
        assert_eq!(
            fixture.git(&root, &["config", "user.name"])?,
            "Existing Author"
        );
        assert_eq!(
            fixture.git(&outside, &["config", "user.name"])?,
            "Updated Global Author"
        );

        fixture.paths.exe = fixture.paths.home.join(".local/bin/gpm");
        let store = Store::load(&fixture.paths)?;
        let (migration, _) = store.installation_migration(&fixture.paths)?.unwrap();
        store.commit(migration)?;
        assert!(helper(&fixture, &root)?.contains(paths::text(&fixture.paths.exe)?));

        let store = Store::load(&fixture.paths)?;
        let rollback = store.rollback(&fixture.paths, Some(previous.id), false)?;
        store.commit(rollback)?;
        assert_eq!(fs::read(&fixture.paths.global)?, before);
        assert_eq!(helper(&fixture, &root)?, "!global-helper");
        let store = Store::load(&fixture.paths)?;
        let rollback = store.rollback(&fixture.paths, None, true)?;
        store.commit(rollback)?;
        assert_eq!(fs::read(&fixture.paths.global)?, original_global);
        assert_eq!(Image::capture(&adopted_file)?, original);
        Store::load(&fixture.paths)?.verify()?;
        Ok(())
    }

    #[test]
    fn setup_merges_a_tracked_legacy_overlay_and_keeps_rollback_usable() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let (root, adopted_file, original) = manual_work(&fixture)?;
        let store = Store::load(&fixture.paths)?;
        let mut profiles = adopt_work(&fixture, &store, &root)?;
        profiles.adopted.get_mut(&root).unwrap().in_place = true;
        let plan = store.edit(&fixture.paths, profiles.clone())?;
        store.commit(plan)?;

        let store = Store::load(&fixture.paths)?;
        let current = store.current()?;
        let legacy = fixture
            .paths
            .home
            .join(".gitconfig.gitprofilemanager-credentials-work.0");
        profiles.prefer_profile_config = true;
        let profile = profiles.entries.get_mut("work").unwrap();
        profile.routes.get_mut(&root).unwrap().accounts.insert(
            "github.com".into(),
            crate::profiles::Account {
                user: "profile-user".into(),
                method: crate::profiles::Method::Gh,
            },
        );
        let binding =
            profile.routes[&root].render(&profile.route_config(&fixture.paths, "work"), false)?;
        let mut split = current.files.clone();
        assert_eq!(split[&adopted_file], original);
        split.insert(legacy.clone(), Image::config(binding));
        let Image::File { bytes, .. } = split.get_mut(&fixture.paths.global).unwrap() else {
            panic!("expected global config");
        };
        bytes.extend_from_slice(git::conditional(&root, &legacy)?.as_bytes());
        let plan = store.plan(current, profiles, split, None, &Images::new())?;
        store.commit(plan)?;

        fs::create_dir(&root)?;
        fixture.git(&root, &["init", "-q"])?;
        let old_exe = std::mem::replace(
            &mut fixture.paths.exe,
            fixture.paths.home.join(".local/bin/gpm"),
        );
        let store = Store::load(&fixture.paths)?;
        let saved = store.current()?;
        assert_eq!(
            saved.legacy_credential_file(&fixture.paths.global, "work", &root)?,
            Some(legacy.clone())
        );
        let (rebind, updated) = store.installation_migration(&fixture.paths)?.unwrap();
        assert_eq!(updated, BTreeSet::from([old_exe]));
        assert_eq!(
            rebind.changes().map(|(path, _)| path).collect::<Vec<_>>(),
            vec![&legacy]
        );
        store.commit(rebind)?;

        let store = Store::load(&fixture.paths)?;
        let plan = store.edit(&fixture.paths, store.current()?.profiles)?;
        assert!(legacy.exists());
        assert_eq!(Image::capture(&adopted_file)?, original);
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        assert_eq!(Image::capture(&legacy)?, Image::Missing);
        assert!(
            !fs::read_to_string(&fixture.paths.global)?.contains("gitprofilemanager-credentials")
        );
        let helper = fixture.git(&root, &["config", "credential.https://github.com.helper"])?;
        assert!(helper.contains(paths::text(&fixture.paths.exe)?));
        assert!(helper.ends_with(" credential-helper 'github.com' 'profile-user'"));
        fs::write(&legacy, b"# untracked file at the former overlay path\n")?;
        assert!(
            store
                .edit(&fixture.paths, store.current()?.profiles)?
                .is_empty()
        );
        assert_eq!(
            fs::read(&legacy)?,
            b"# untracked file at the former overlay path\n"
        );
        fs::remove_file(&legacy)?;

        let rollback = store.rollback(&fixture.paths, Some(saved.id), false)?;
        store.commit(rollback)?;
        assert_eq!(Image::capture(&adopted_file)?, original);
        assert!(fs::read_to_string(&legacy)?.contains(paths::text(&fixture.paths.exe)?));
        Store::load(&fixture.paths)?.verify()?;
        Ok(())
    }

    #[test]
    fn ownership_moves_an_overlay_and_preserves_the_original_through_migration_and_rollback()
    -> Result<()> {
        let mut fixture = Fixture::new()?;
        let (root, file, _) = manual_work(&fixture)?;
        let mut source = fs::read_to_string(&file)?;
        source.push_str(
            "[credential \"https://github.enterprise.test\"]\n\thelper = \"\"\n\thelper = !/opt/homebrew/bin/gh auth git-credential\n",
        );
        source.push_str("[credential \"https://github.com\"]\n\thelper = osxkeychain\n");
        fs::write(&file, source)?;
        fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o640))?;
        let original = Image::capture(&file)?;
        fs::create_dir(&root)?;
        fixture.git(&root, &["init", "-q"])?;
        let original_global = fs::read(&fixture.paths.global)?;
        let store = Store::load(&fixture.paths)?;
        let mut borrowed = adopt_work(&fixture, &store, &root)?;
        borrowed
            .entries
            .get_mut("work")
            .unwrap()
            .routes
            .get_mut(&root)
            .unwrap()
            .accounts
            .insert(
                "github.com".into(),
                crate::profiles::Account {
                    user: "fixture-work".into(),
                    method: crate::profiles::Method::Gh,
                },
            );
        let plan = store.edit(&fixture.paths, borrowed.clone())?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        let previous = store.current()?;
        let overlay = previous.config_file(&fixture.paths.global, "work", &root)?;
        assert_ne!(overlay, file);
        assert_eq!(Image::capture(&file)?, original);
        assert!(overlay.is_file());

        let mut owned = borrowed;
        owned.adopted.get_mut(&root).unwrap().in_place = true;
        let plan = store.edit(&fixture.paths, owned.clone())?;
        assert_eq!(Image::capture(&file)?, original);
        assert!(plan.changes().any(|(path, _)| path == &file));
        store.commit(plan)?;
        assert!(!overlay.exists());
        let Image::File { bytes, mode } = &original else {
            panic!("expected original file");
        };
        let Image::File {
            bytes: managed,
            mode: managed_mode,
        } = Image::capture(&file)?
        else {
            panic!("expected managed file")
        };
        assert!(managed.starts_with(bytes));
        assert_eq!(managed_mode, *mode);
        assert_eq!(
            fixture.git(
                &root,
                &["config", "credential.https://github.enterprise.test.helper"]
            )?,
            "!/opt/homebrew/bin/gh auth git-credential"
        );
        assert_eq!(
            fixture.git(
                &root,
                &[
                    "config",
                    "--show-origin",
                    "credential.https://github.com.username"
                ]
            )?,
            format!("file:{}\tfixture-work", file.display())
        );
        let store = Store::load(&fixture.paths)?;
        assert!(store.edit(&fixture.paths, owned)?.is_empty());

        fixture.paths.exe = fixture.paths.home.join(".local/bin/gpm");
        let (migration, _) = store.installation_migration(&fixture.paths)?.unwrap();
        store.commit(migration)?;
        assert!(fs::read(&file)?.starts_with(bytes));
        assert!(
            fixture
                .git(&root, &["config", "credential.https://github.com.helper"])?
                .contains(paths::text(&fixture.paths.exe)?)
        );
        let store = Store::load(&fixture.paths)?;
        let plan = store.rollback(&fixture.paths, Some(previous.id), false)?;
        store.commit(plan)?;
        assert_eq!(Image::capture(&file)?, original);
        assert!(overlay.is_file());
        let store = Store::load(&fixture.paths)?;
        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;
        assert_eq!(Image::capture(&file)?, original);
        assert_eq!(fs::read(&fixture.paths.global)?, original_global);
        Ok(())
    }

    #[test]
    fn ownership_refuses_a_shared_adopted_source_without_changes() -> Result<()> {
        let fixture = Fixture::new()?;
        let (root, file, original) = manual_work(&fixture)?;
        let alias = fixture.paths.home.join("work-alias.inc");
        std::os::unix::fs::symlink(&file, alias)?;
        let mut global = fs::read(&fixture.paths.global)?;
        global.extend_from_slice(b"[includeIf \"gitdir:./another/\"]\n\tpath = work-alias.inc\n");
        fs::write(&fixture.paths.global, &global)?;
        let store = Store::load(&fixture.paths)?;
        let mut desired = adopt_work(&fixture, &store, &root)?;
        desired.adopted.get_mut(&root).unwrap().in_place = true;
        let error = store
            .edit(&fixture.paths, desired)
            .err()
            .context("shared target must be blocked")?;
        assert!(error.to_string().contains("only direct global reference"));
        assert_eq!(Image::capture(&file)?, original);
        assert_eq!(fs::read(&fixture.paths.global)?, global);
        assert!(!fixture.paths.state.exists());
        Ok(())
    }

    #[test]
    fn ownership_refuses_to_restore_stale_bytes_when_readopting_a_file() -> Result<()> {
        let fixture = Fixture::new()?;
        let (root, file, _) = manual_work(&fixture)?;
        let store = Store::load(&fixture.paths)?;
        let mut desired = adopt_work(&fixture, &store, &root)?;
        desired.adopted.get_mut(&root).unwrap().in_place = true;
        let plan = store.edit(&fixture.paths, desired.clone())?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;

        let mut edited = fs::read(&file)?;
        edited.extend_from_slice(b"# user edit after rollback\n");
        fs::write(&file, &edited)?;
        let store = Store::load(&fixture.paths)?;
        let error = store
            .edit(&fixture.paths, desired)
            .err()
            .context("re-adopting a changed source must be blocked")?;
        assert!(
            error
                .to_string()
                .contains("changed since it was last managed")
        );
        assert_eq!(fs::read(&file)?, edited);
        Ok(())
    }

    #[test]
    fn adopting_work_alongside_personal_preserves_live_settings_and_the_borrowed_file() -> Result<()>
    {
        let fixture = Fixture::new()?;
        let (root, file, source) = manual_work(&fixture)?;
        let original_global = fs::read(&fixture.paths.global)?;
        let repo = root.join("repo");
        fs::create_dir_all(&repo)?;
        fixture.git(&repo, &["init", "-q"])?;

        let store = Store::load(&fixture.paths)?;
        let mut personal = fixture.profiles();
        let mut profile = personal.entries.remove("work").unwrap();
        let route = profile.routes.remove(&fixture.work).unwrap();
        let personal_root = fixture.paths.home.join("personal");
        profile.routes.insert(personal_root.clone(), route);
        personal.entries.insert("personal".into(), profile);
        let archive = personal.archive.as_ref().unwrap().path.clone();
        let plan = store.edit(&fixture.paths, personal)?;
        store.commit(plan)?;
        assert!(archive.exists());

        let store = Store::load(&fixture.paths)?;
        let desired = adopt_work(&fixture, &store, &root)?;
        let plan = store.edit(&fixture.paths, desired.clone())?;
        assert!(!plan.changes().any(|(path, _)| path == &file));
        store.commit(plan)?;
        assert!(!archive.exists());

        assert!(
            fs::read(&fixture.paths.global)?.starts_with(
                &[crate::profiles::MANAGED_HEADER.as_bytes(), &original_global].concat()
            )
        );
        assert_eq!(
            fixture.git(&repo, &["config", "user.email"])?,
            "existing@example.test"
        );
        assert_eq!(
            fixture.git(&repo, &["config", "credential.helper"])?,
            "osxkeychain"
        );
        assert_eq!(
            fixture.git(&repo, &["config", "init.defaultBranch"])?,
            "trunk"
        );
        assert_eq!(Image::capture(&file)?, source);

        let store = Store::load(&fixture.paths)?;
        let mut updated = desired;
        let routes = &mut updated.entries.get_mut("work").unwrap().routes;
        routes.get_mut(&root).unwrap().email = "updated@example.test".into();
        routes.insert(
            fixture.work.clone(),
            fixture.profiles().entries["work"].routes[&fixture.work].clone(),
        );
        let plan = store.edit(&fixture.paths, updated)?;
        store.commit(plan)?;
        assert_eq!(
            fixture.git(&repo, &["config", "user.email"])?,
            "updated@example.test"
        );
        fixture.git(&fixture.work, &["init", "-q"])?;
        assert_eq!(
            fixture.git(&fixture.work, &["config", "user.email"])?,
            "work@example.com"
        );
        assert_eq!(Image::capture(&file)?, source);

        let store = Store::load(&fixture.paths)?;
        let mut removed = store.current()?.profiles;
        removed.entries.remove("work");
        let plan = store.edit(&fixture.paths, removed)?;
        store.commit(plan)?;
        assert!(repo.join(".git").exists());
        assert_eq!(Image::capture(&file)?, source);
        assert!(!fs::read_to_string(&fixture.paths.global)?.contains("path = .gitconfig-work"));

        let store = Store::load(&fixture.paths)?;

        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, original_global);
        assert_eq!(
            fixture.git(&repo, &["config", "user.email"])?,
            "existing@example.test"
        );
        assert_eq!(Image::capture(&file)?, source);
        Ok(())
    }

    #[test]
    fn adoption_rejects_drift_in_the_global_and_borrowed_files_after_review() -> Result<()> {
        let fixture = Fixture::new()?;
        let (root, file, _) = manual_work(&fixture)?;

        let store = Store::load(&fixture.paths)?;
        let mut existing = fixture.profiles();
        let personal = existing.entries.remove("work").unwrap();
        existing.entries.insert("personal".into(), personal);
        existing.keep_original_in_place = true;
        existing.archive = None;
        let plan = store.edit(&fixture.paths, existing)?;
        store.commit(plan)?;
        for path in [&file, &fixture.paths.global] {
            let store = Store::load(&fixture.paths)?;
            let desired = adopt_work(&fixture, &store, &root)?;
            let plan = store.edit(&fixture.paths, desired)?;
            assert!(!plan.is_empty());
            assert_eq!(plan.changes().count(), 0);
            let before = fs::read(path)?;
            let after = [before.as_slice(), b"# changed externally\n"].concat();
            fs::write(path, &after)?;
            let error = store.commit(plan).unwrap_err();
            assert!(error.to_string().contains("Path changed since preview"));
            assert_eq!(fs::read(path)?, after);
            assert_eq!(Store::load(&fixture.paths)?.current()?.id, 1);
            fs::write(path, before)?;
        }
        Ok(())
    }

    #[test]
    fn moves_the_legacy_marker_only_after_review_and_refuses_external_credential_edits()
    -> Result<()> {
        let fixture = Fixture::new()?;
        let mut profiles = fixture.profiles();

        profiles
            .entries
            .get_mut("work")
            .unwrap()
            .routes
            .get_mut(&fixture.work)
            .unwrap()
            .accounts
            .insert(
                "example.test".into(),
                crate::profiles::Account {
                    user: "example-user".into(),
                    method: crate::profiles::Method::Gh,
                },
            );
        profiles.archive = None;
        profiles.keep_original_in_place = true;
        let store = Store::load(&fixture.paths)?;
        let original = store.original()?;
        let mut previous_files =
            profiles.render(&fixture.paths, &original, true, &Images::new())?;
        let include = crate::common::git::conditional(
            &fixture.work,
            &profiles.config_file(&fixture.paths.global, "work", &fixture.work)?,
        )?;
        let legacy = [
            fixture.original.as_slice(),
            b"\n\n",
            crate::profiles::MANAGED_HEADER.as_bytes(),
            include.as_bytes(),
        ]
        .concat();

        let Some(Image::File { bytes, .. }) = previous_files.get_mut(&fixture.paths.global) else {
            anyhow::bail!("Expected a rendered global config");
        };
        *bytes = legacy.clone();
        let plan = store.plan(
            store.current()?,
            profiles.clone(),
            previous_files,
            Some(&original),
            &Images::new(),
        )?;
        store.commit(plan)?;

        let store = Store::load(&fixture.paths)?;
        let plan = store.edit(&fixture.paths, profiles.clone())?;
        assert_eq!(fs::read(&fixture.paths.global)?, legacy);
        assert_eq!(
            plan.changes().map(|(path, _)| path).collect::<Vec<_>>(),
            [&fixture.paths.global]
        );
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        assert!(store.edit(&fixture.paths, profiles.clone())?.is_empty());

        fixture.git(
            &fixture.paths.home,
            &[
                "config",
                "--global",
                "--add",
                "credential.https://example.test.helper",
                "osxkeychain",
            ],
        )?;
        let edited = fs::read(&fixture.paths.global)?;

        for result in [
            store.edit(&fixture.paths, profiles),
            store.rollback(&fixture.paths, None, true),
        ] {
            let error = result
                .err()
                .context("External credential edit should block the transaction")?;
            assert!(error.to_string().contains("External change detected"));
        }
        assert_eq!(fs::read(&fixture.paths.global)?, edited);
        Ok(())
    }

    #[test]
    fn reconciliation_adopts_new_profiles_and_keeps_external_gh_helpers_global() -> Result<()> {
        let fixture = Fixture::new()?;
        let store = Store::load(&fixture.paths)?;
        let mut profiles = fixture.profiles();
        profiles.keep_original_in_place = true;
        profiles.archive = None;
        let mut work = profiles.entries.remove("work").unwrap();
        work.routes.get_mut(&fixture.work).unwrap().accounts.insert(
            "github.com".into(),
            crate::profiles::Account {
                user: "personal-user".into(),
                method: crate::profiles::Method::Keychain,
            },
        );
        profiles.entries.insert("personal".into(), work);
        let plan = store.edit(&fixture.paths, profiles)?;
        store.commit(plan)?;
        let previous_global = fs::read(&fixture.paths.global)?;
        let work_root = fixture.paths.home.join("work");
        let work_repo = work_root.join("repo");
        let borrowed = fixture.paths.home.join(".gitconfig-work");
        let settings = b"[user]\n\tname = Existing Work\n\temail = new-work@example.test\n";
        fs::write(&borrowed, settings)?;
        fs::create_dir_all(&work_repo)?;
        fixture.git(&work_repo, &["init", "-q"])?;
        fixture.git(&fixture.work, &["init", "-q"])?;
        let credential_key = "credential.https://github.com.helper";
        for value in ["", "!/opt/homebrew/bin/gh auth git-credential"] {
            fixture.git(
                &fixture.paths.home,
                &["config", "--global", "--add", credential_key, value],
            )?;
        }
        fixture.git(
            &fixture.paths.home,
            &[
                "config",
                "--global",
                "--add",
                "includeIf.gitdir:~/work/.path",
                ".gitconfig-work",
            ],
        )?;
        let edited = fs::read(&fixture.paths.global)?;
        let previous_manifest = fs::read(fixture.paths.state.join(MANIFEST))?;
        crate::app::run(
            &fixture.paths,
            crate::Operation::Setup {
                profile: "personal".into(),
                preview: true,
                migrate: true,
            },
            true,
            &[],
            false,
        )?;
        assert_eq!(fs::read(&fixture.paths.global)?, edited);
        assert_eq!(
            fs::read(fixture.paths.state.join(MANIFEST))?,
            previous_manifest
        );

        let git = Git::find()?;
        let store = Store::load(&fixture.paths)?;
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected reconciliation")?;
        assert_eq!(review.adopted, [("work".into(), work_root)]);

        assert!(
            matches!(&review.edits[..], [Drift::Settings { profile: None, edits }] if edits[0].key == credential_key)
        );

        let plan = store.plan_reconciliation(&fixture.paths, &git, &review, &BTreeMap::new())?;
        assert_eq!(
            plan.changes().map(|(path, _)| path).collect::<Vec<_>>(),
            [&fixture.paths.global]
        );
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        store.verify()?;
        assert_eq!(
            fixture.git(&work_repo, &["config", "user.email"])?,
            "new-work@example.test"
        );
        assert_eq!(
            fixture.git(&work_repo, &["config", credential_key])?,
            "!/opt/homebrew/bin/gh auth git-credential"
        );
        assert_eq!(
            fixture.git(&fixture.work, &["config", credential_key])?,
            "osxkeychain"
        );
        assert_eq!(fs::read(&borrowed)?, settings);
        assert!(
            store
                .edit(&fixture.paths, store.current()?.profiles)?
                .is_empty()
        );

        let adopted_global = fs::read(&fixture.paths.global)?;
        fixture.git(
            &fixture.paths.home,
            &[
                "config",
                "--global",
                "--replace-all",
                credential_key,
                "manager",
            ],
        )?;
        fixture.git(
            &fixture.paths.home,
            &["config", "--global", "init.defaultBranch", "trunk"],
        )?;
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected updated global settings")?;

        assert_eq!(review.edits.len(), 2);
        assert!(review.adopted.is_empty());

        let plan = store.plan_reconciliation(&fixture.paths, &git, &review, &BTreeMap::new())?;
        store.commit(plan)?;
        assert_eq!(
            fixture.git(&work_repo, &["config", credential_key])?,
            "manager"
        );
        assert_eq!(
            fixture.git(&fixture.work, &["config", credential_key])?,
            "osxkeychain"
        );
        assert_eq!(
            fixture.git(&work_repo, &["config", "init.defaultBranch"])?,
            "trunk"
        );

        let outside = fixture.paths.home.join("outside");
        fs::create_dir(&outside)?;
        fixture.git(&outside, &["init", "-q"])?;
        assert_eq!(
            fixture.git(&outside, &["symbolic-ref", "--short", "HEAD"])?,
            "trunk"
        );
        let store = Store::load(&fixture.paths)?;

        let plan = store.rollback(&fixture.paths, None, false)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, adopted_global);
        let store = Store::load(&fixture.paths)?;

        let plan = store.rollback(&fixture.paths, Some(1), false)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, previous_global);
        assert_eq!(fs::read(&borrowed)?, settings);
        let store = Store::load(&fixture.paths)?;

        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, fixture.original);
        Ok(())
    }

    #[test]
    fn reconciliation_imports_scoped_account_edits_and_rechecks_after_review() -> Result<()> {
        let fixture = Fixture::new()?;
        let mut profiles = fixture.profiles();
        profiles
            .entries
            .get_mut("work")
            .unwrap()
            .routes
            .get_mut(&fixture.work)
            .unwrap()
            .accounts
            .insert(
                "example.test".into(),
                crate::profiles::Account {
                    user: "original-user".into(),
                    method: crate::profiles::Method::Keychain,
                },
            );
        let store = Store::load(&fixture.paths)?;
        let plan = store.edit(&fixture.paths, profiles.clone())?;
        store.commit(plan)?;
        let git = Git::find()?;
        let profile_file = fixture.paths.home.join(".gitconfig-work");
        let file = profile_file.to_str().context("Test path is not UTF-8")?;
        let set =
            |key, value| fixture.git(&fixture.paths.home, &["config", "--file", file, key, value]);
        set("user.email", "edited@example.test")?;
        set("credential.https://example.test.username", "edited-user")?;
        let store = Store::load(&fixture.paths)?;
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected reconciliation")?;

        assert_eq!(review.edits[0].source(), Some("work"));

        let plan = store.plan_reconciliation(&fixture.paths, &git, &review, &BTreeMap::new())?;
        set("user.email", "after-preview@example.test")?;
        let error = store.commit(plan).unwrap_err();
        assert!(error.to_string().contains("Path changed since preview"));
        let store = Store::load(&fixture.paths)?;
        assert_eq!(store.current()?.id, 1);
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected reconciliation")?;

        let plan = store.plan_reconciliation(&fixture.paths, &git, &review, &BTreeMap::new())?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        let current = store.current()?;
        let route = &current.profiles.entries["work"].routes[&fixture.work];
        assert_eq!(route.email, "after-preview@example.test");
        assert_eq!(route.accounts["example.test"].user, "edited-user");
        assert!(store.edit(&fixture.paths, current.profiles)?.is_empty());

        let plan = store.rollback(&fixture.paths, None, false)?;
        store.commit(plan)?;
        assert_eq!(Store::load(&fixture.paths)?.current()?.profiles, profiles);
        Ok(())
    }

    #[test]
    fn reconciliation_moves_the_initial_branch_to_an_adopted_profile_only() -> Result<()> {
        let fixture = Fixture::new()?;
        let (root, borrowed, source) = manual_work(&fixture)?;
        let mut personal = fixture.profiles();
        let profile = personal.entries.remove("work").unwrap();
        personal.entries.insert("personal".into(), profile);
        personal.archive = None;
        personal.keep_original_in_place = true;
        let store = Store::load(&fixture.paths)?;
        let plan = store.edit(&fixture.paths, personal)?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        let adopted = adopt_work(&fixture, &store, &root)?;
        let plan = store.edit(&fixture.paths, adopted)?;
        store.commit(plan)?;

        let work_repo = root.join("new");
        let personal_repo = fixture.work.join("new");
        let reference = fixture.paths.home.join("reference");
        for path in [&personal_repo, &reference] {
            fs::create_dir_all(path)?;
        }
        fixture.git(&reference, &["init", "-q"])?;
        let branch = |path: &Path| fixture.git(path, &["symbolic-ref", "--short", "HEAD"]);
        let fallback = branch(&reference)?;

        let git = Git::find()?;
        let store = Store::load(&fixture.paths)?;
        let before_move = store.current()?.id;
        fixture.git(
            &fixture.paths.home,
            &["config", "--global", "init.defaultBranch", "team/start"],
        )?;
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected a scope choice")?;

        assert!(
            matches!(&review.edits[..], [Drift::Settings { profile: None, edits }] if edits[0].key == reconcile::DEFAULT_BRANCH_KEY)
        );
        let plan = store.plan_reconciliation(
            &fixture.paths,
            &git,
            &review,
            &BTreeMap::from([(0, "work".into())]),
        )?;
        assert!(!plan.changes().any(|(path, _)| path == &borrowed));
        store.commit(plan)?;

        let store = Store::load(&fixture.paths)?;
        store.verify()?;
        let current = store.current()?;
        assert_eq!(
            current.profiles.entries["work"].default_branch.as_deref(),
            Some("team/start")
        );
        assert!(
            current.profiles.entries["personal"]
                .default_branch
                .is_none()
        );
        assert!(
            !git.direct_entries(&fixture.paths.global)?
                .iter()
                .any(|(key, _)| key == b"init.defaultbranch")
        );
        assert_eq!(Image::capture(&borrowed)?, source);

        assert!(!root.exists());
        fs::create_dir_all(&work_repo)?;
        fixture.git(&work_repo, &["init", "-q"])?;
        fixture.git(&personal_repo, &["init", "-q"])?;
        assert_eq!(branch(&work_repo)?, "team/start");
        assert_eq!(branch(&personal_repo)?, fallback);

        let overlay = current.config_file(&fixture.paths.global, "work", &root)?;
        let mut overlay_contents = fs::read(&overlay)?;
        overlay_contents.extend_from_slice(
            b"\n[credential \"https://example.test\"]\n\tusername = work\n\thelper = \"\"\n\thelper = osxkeychain\n\tuseHttpPath = true\n",
        );
        fs::write(&overlay, overlay_contents)?;
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected the overlay account edit")?;

        let plan = store.plan_reconciliation(&fixture.paths, &git, &review, &BTreeMap::new())?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        store.verify()?;
        assert_eq!(
            fixture.git(
                &work_repo,
                &["config", "credential.https://example.test.username"]
            )?,
            "work"
        );
        assert_eq!(
            fixture.git(&work_repo, &["config", "init.defaultBranch"])?,
            "team/start"
        );
        assert_eq!(
            fixture.git(&work_repo, &["config", "user.email"])?,
            "existing@example.test"
        );

        let plan = store.rollback(&fixture.paths, Some(before_move), false)?;
        store.commit(plan)?;
        assert_eq!(
            fixture.git(&work_repo, &["config", "init.defaultBranch"])?,
            "trunk"
        );
        assert_eq!(Image::capture(&borrowed)?, source);
        Ok(())
    }

    #[test]
    fn reconciliation_replaces_a_managed_initial_branch_without_editing_global_includes()
    -> Result<()> {
        let fixture = Fixture::new()?;
        let included = fixture.paths.home.join("defaults.gitconfig");
        let fallback = b"[init]\n\tdefaultBranch = fallback\n";
        fs::write(&included, fallback)?;
        let original = b"[include]\n\tpath = defaults.gitconfig\n";
        fs::write(&fixture.paths.global, original)?;
        let mut profiles = fixture.profiles();
        profiles.archive = None;
        profiles.keep_original_in_place = true;
        profiles.entries.get_mut("work").unwrap().default_branch = Some("old-work".into());
        let store = Store::load(&fixture.paths)?;
        let plan = store.edit(&fixture.paths, profiles)?;
        store.commit(plan)?;

        let init = |path: &Path| -> Result<String> {
            fs::create_dir_all(path)?;
            fixture.git(path, &["init", "-q"])?;
            fixture.git(path, &["symbolic-ref", "--short", "HEAD"])
        };
        let existing = fixture.work.join("existing");
        assert_eq!(init(&existing)?, "old-work");
        for value in ["earlier", "new-work"] {
            fixture.git(
                &fixture.paths.home,
                &["config", "--global", "--add", "init.defaultBranch", value],
            )?;
        }
        let git = Git::find()?;
        let store = Store::load(&fixture.paths)?;
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected a scope choice")?;

        assert_eq!(
            review.destinations(&review.edits[0]).collect::<Vec<_>>(),
            ["work"]
        );
        let plan = store.plan_reconciliation(
            &fixture.paths,
            &git,
            &review,
            &BTreeMap::from([(0, "work".into())]),
        )?;
        store.commit(plan)?;

        let store = Store::load(&fixture.paths)?;
        store.verify()?;
        assert_eq!(init(&fixture.work.join("next"))?, "new-work");
        assert_eq!(init(&fixture.paths.home.join("outside"))?, "fallback");
        assert_eq!(
            fixture.git(&existing, &["symbolic-ref", "--short", "HEAD"])?,
            "old-work"
        );
        assert_eq!(fs::read(&included)?, fallback);

        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, original);
        assert_eq!(fs::read(&included)?, fallback);
        Ok(())
    }

    #[test]
    fn reconciliation_keeps_and_moves_independent_global_edits_and_scoped_defaults() -> Result<()> {
        let fixture = Fixture::new()?;
        let mut profiles = fixture.profiles();
        let personal_root = fixture.paths.home.join("personal");
        let mut personal = profiles.entries["work"].clone();
        personal.routes = BTreeMap::from([(
            personal_root.clone(),
            personal.routes[&fixture.work].clone(),
        )]);
        profiles.entries.insert("personal".into(), personal);
        let store = Store::load(&fixture.paths)?;
        let plan = store.edit(&fixture.paths, profiles)?;
        store.commit(plan)?;
        let credential = "credential.https://example.test.helper";

        let mut global = fs::read(&fixture.paths.global)?;
        global.extend_from_slice(
            b"\n[pull]\n\trebase\n[fetch]\n\tprune = true\n[credential \"https://example.test\"]\n\thelper = osxkeychain\n[safe]\n\tdirectory = /example/repo\n",
        );
        fs::write(&fixture.paths.global, global)?;

        let git = Git::find()?;
        let store = Store::load(&fixture.paths)?;
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected global changes")?;
        let mut moves = BTreeMap::new();
        for (index, edit) in review.edits.iter().enumerate() {
            let keys = edit.keys();
            if keys.contains("safe.directory") {
                assert!(review.destinations(edit).next().is_none());
            }
            if keys.contains("pull.rebase") || keys.contains(credential) {
                moves.insert(index, "work".into());
            }
        }
        let global_before = fs::read(&fixture.paths.global)?;
        let state_before = fs::read(fixture.paths.state.join(MANIFEST))?;
        crate::app::run(
            &fixture.paths,
            crate::Operation::Remove {
                profile: "work".into(),
                preview: true,
            },
            true,
            &[],
            false,
        )?;
        assert_eq!(fs::read(&fixture.paths.global)?, global_before);
        assert_eq!(fs::read(fixture.paths.state.join(MANIFEST))?, state_before);
        assert_eq!(moves.len(), 2);
        let plan = store.plan_reconciliation(&fixture.paths, &git, &review, &moves)?;
        store.commit(plan)?;

        let work_repo = fixture.work.join("repo");
        let personal_repo = personal_root.join("repo");
        let outside = fixture.paths.home.join("outside");
        for path in [&work_repo, &personal_repo, &outside] {
            fs::create_dir(path)?;
            fixture.git(path, &["init", "-q"])?;
            assert_eq!(fixture.git(path, &["config", "fetch.prune"])?, "true");
        }
        assert_eq!(
            fixture.git(&work_repo, &["config", "--bool", "pull.rebase"])?,
            "true"
        );
        assert_eq!(
            fixture.git(&work_repo, &["config", credential])?,
            "osxkeychain"
        );
        for path in [&outside, &personal_repo] {
            assert!(
                fixture
                    .git(path, &["config", "--get", "pull.rebase"])
                    .is_err()
            );
            assert!(fixture.git(path, &["config", "--get", credential]).is_err());
        }
        assert_eq!(
            fixture.git(&outside, &["config", "safe.directory"])?,
            "/example/repo"
        );

        let work_settings = crate::profiles::settings_file(&fixture.paths.global, "work")?;
        fixture.git(
            &work_repo,
            &[
                "config",
                "--file",
                work_settings.to_str().context("Test path is not UTF-8")?,
                "pull.rebase",
                "false",
            ],
        )?;
        let store = Store::load(&fixture.paths)?;
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected profile default change")?;
        assert_eq!(
            review.destinations(&review.edits[0]).collect::<Vec<_>>(),
            ["personal"]
        );
        let plan = store.plan_reconciliation(
            &fixture.paths,
            &git,
            &review,
            &BTreeMap::from([(0, "personal".into())]),
        )?;
        store.commit(plan)?;
        assert_eq!(
            fixture.git(&work_repo, &["config", "--bool", "pull.rebase"])?,
            "true"
        );
        assert_eq!(
            fixture.git(&personal_repo, &["config", "--bool", "pull.rebase"])?,
            "false"
        );
        let store = Store::load(&fixture.paths)?;
        store.verify()?;

        let plan = store.rollback(&fixture.paths, None, true)?;
        store.commit(plan)?;
        assert_eq!(fs::read(&fixture.paths.global)?, fixture.original);
        assert!(!work_settings.exists());
        Ok(())
    }

    #[test]
    fn reconciliation_moves_route_edits_without_copying_unedited_identity_fields() -> Result<()> {
        let fixture = Fixture::new()?;
        let mut profiles = fixture.profiles();
        let root = fixture.paths.home.join("personal");
        let mut route = profiles.entries["work"].routes[&fixture.work].clone();
        route.name = "Personal Author".into();
        route.email = "old-personal@example.test".into();
        profiles.entries.insert(
            "personal".into(),
            Profile {
                routes: BTreeMap::from([(root.clone(), route)]),
                ..Profile::default()
            },
        );
        let store = Store::load(&fixture.paths)?;
        let plan = store.edit(&fixture.paths, profiles)?;
        store.commit(plan)?;
        let store = Store::load(&fixture.paths)?;
        let file = store
            .current()?
            .config_file(&fixture.paths.global, "work", &fixture.work)?;
        let old = fs::read(&file)?;
        for (key, value) in [
            ("user.email", "new@example.test"),
            ("push.default", "current"),
        ] {
            fixture.git(
                &fixture.work,
                &[
                    "config",
                    "--file",
                    file.to_str().context("Test path is not UTF-8")?,
                    key,
                    value,
                ],
            )?;
        }
        let git = Git::find()?;
        let review = store
            .reconcile(&fixture.paths, &git)?
            .context("Expected directory edits")?;
        assert_eq!(
            review.destinations(&review.edits[0]).collect::<Vec<_>>(),
            ["personal"]
        );
        let plan = store.plan_reconciliation(
            &fixture.paths,
            &git,
            &review,
            &BTreeMap::from([(0, "personal".into())]),
        )?;
        store.commit(plan)?;
        assert_eq!(fs::read(file)?, old);
        fixture.git(&root, &["init", "-q"])?;
        assert_eq!(
            fixture.git(&root, &["config", "user.name"])?,
            "Personal Author"
        );
        assert_eq!(
            fixture.git(&root, &["config", "user.email"])?,
            "new@example.test"
        );
        assert_eq!(fixture.git(&root, &["config", "push.default"])?, "current");
        Store::load(&fixture.paths)?.verify()?;
        Ok(())
    }

    #[test]
    fn reconciliation_rejects_unrecognized_helpers_without_persisting_them() -> Result<()> {
        let fixture = Fixture::new()?;
        let store = Store::load(&fixture.paths)?;
        let plan = store.edit(&fixture.paths, fixture.profiles())?;
        store.commit(plan)?;
        fixture.git(
            &fixture.paths.home,
            &[
                "config",
                "--global",
                "--add",
                "credential.https://example.test.helper",
                "!unrecognized-fixture-helper",
            ],
        )?;
        let before = fs::read(&fixture.paths.global)?;
        let state_before = fs::read(fixture.paths.state.join(MANIFEST))?;
        let store = Store::load(&fixture.paths)?;
        let error = store
            .reconcile(&fixture.paths, &Git::find()?)
            .err()
            .context("Unsupported helper must not be imported")?;
        assert!(format!("{error:#}").contains("credential helper is not supported"));
        assert!(!format!("{error:#}").contains("unrecognized-fixture-helper"));
        assert_eq!(fs::read(&fixture.paths.global)?, before);
        assert_eq!(fs::read(fixture.paths.state.join(MANIFEST))?, state_before);
        Ok(())
    }

    #[test]
    fn state_lock_releases_even_if_a_child_still_has_the_descriptor() -> Result<()> {
        let fixture = Fixture::new()?;
        let guard = lock(&fixture.paths.state)?;

        let inherited_descriptor = guard.0.try_clone()?;

        assert!(lock(&fixture.paths.state).is_err());
        drop(guard);
        let _next_guard = lock(&fixture.paths.state)?;
        drop(inherited_descriptor);
        Ok(())
    }

    #[test]
    fn recovery_finishes_an_approved_partial_transaction_and_refuses_drift() -> Result<()> {
        let fixture = Fixture::new()?;
        let store = Store::load(&fixture.paths)?;
        let mut plan = store.edit(&fixture.paths, fixture.profiles())?;
        let lock = lock(&fixture.paths.state)?;
        persist(&fixture.paths.state, &mut plan.prepared, true)?;
        let archived = fixture.paths.home.join(".gitconfig-original");
        files::apply(
            &archived,
            &plan.prepared.pending.as_ref().unwrap()[&archived],
        )?;
        drop(lock);
        let store = Store::load(&fixture.paths)?;
        assert!(store.current().is_err());
        store.recover()?;
        let store = Store::load(&fixture.paths)?;
        store.verify()?;

        let rollback = store.rollback(&fixture.paths, None, true)?;
        fs::write(&fixture.paths.global, b"# external change\n")?;

        assert_eq!(
            store.current()?.first_changed_path()?,
            Some(fixture.paths.global.as_path())
        );
        assert!(store.verify().is_err());
        assert!(store.commit(rollback).is_err());
        assert_eq!(fs::read(&fixture.paths.global)?, b"# external change\n");
        Ok(())
    }

    #[test]
    fn retention_is_exclusive_and_keeps_original_baseline() -> Result<()> {
        let mut manifest = Manifest::new(Path::new("/global"));
        manifest
            .baseline
            .insert("/global".into(), Image::config(vec![7; 128]));
        for id in 1..=4 {
            manifest.revisions.push(Revision {
                id,
                files: BTreeMap::from([(
                    format!("/settings-{id}").into(),
                    Image::config(vec![7; 256]),
                )]),
                ..Revision::default()
            });
        }
        let baseline = manifest.baseline.clone();
        let limit = manifest.encode()?.len() as u64;
        let bytes = fit(&mut manifest, 0, limit, false)?;
        assert!((bytes.len() as u64) < limit);
        assert_eq!(
            manifest
                .revisions
                .iter()
                .map(|revision| revision.id)
                .collect::<Vec<_>>(),
            [2, 3, 4]
        );
        assert_eq!(manifest.baseline, baseline);
        assert!(fit(&mut manifest, 0, 100, true).is_err());
        assert_eq!(manifest.baseline, baseline);
        Ok(())
    }
}
