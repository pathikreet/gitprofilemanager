use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use crate::{
    adopt::{Adopted, Discovery},
    auth,
    common::{files::Image, git::Git, paths::Paths, terminal},
    gh_cli::{self, ConfigMove},
    profiles::{self, Account, Archive, Method, Profiles, Route},
    state::{Plan, Store},
};

#[derive(Clone, Copy)]
pub enum Reconciliation {
    None,
    New { has_gitdir: bool },
    ArchivedGitdir,
}
impl Reconciliation {
    pub fn inspect(paths: &Paths, git: &Git, store: &Store, profiles: &Profiles) -> Result<Self> {
        if profiles.entries.is_empty() {
            if let Image::File { bytes, .. } = store.original()? {
                ensure!(
                    !profiles::has_managed_header(&bytes),
                    "Git configuration is already managed by gpm. Use its original state directory."
                );
                let has_gitdir = matches!(Image::capture(&paths.global)?, Image::File { .. })
                    && git.has_gitdir_include(&paths.global)?;
                return Ok(Self::New { has_gitdir });
            }
        } else if let Some(archive) = &profiles.archive
            && !archive.work_only
            && matches!(Image::capture(&archive.path)?, Image::File { .. })
            && git.has_gitdir_include(&archive.path)?
        {
            return Ok(Self::ArchivedGitdir);
        }
        Ok(Self::None)
    }

    pub fn can_keep_in_place(self) -> bool {
        matches!(self, Self::New { has_gitdir: true } | Self::ArchivedGitdir)
    }
}

struct Draft<'a> {
    original: &'a Profiles,
    profiles: Profiles,
    reconciliation: Reconciliation,
    gh_move: Option<(String, ConfigMove)>,
}

enum SetupNode {
    Reconcile,
    GitHubCli,
    Adopt,
    Profile(String),
    AddProfile,
    PathHelp,
    Review,
    Cancel,
}

enum ProfileNode {
    AddDirectory,
    Directory(PathBuf),
    OwnSource(PathBuf),
    Discard,
    Back,
}

enum RouteNode {
    Author,
    Credentials,
    Save,
    Back,
}

pub fn wizard(
    paths: &Paths,
    git: &Git,
    store: &Store,
    current: &Profiles,
    initial: &str,
    reconciliation: Reconciliation,
    discovered: Discovery,
) -> Result<Option<Plan>> {
    let mut draft = Draft::new(current, initial, reconciliation);
    if !terminal::on_path(&paths.exe) {
        terminal::show_path_help(&paths.exe)?;
    }
    let mut selected = None;
    loop {
        let nodes = draft.tree(&discovered);
        let default = selected.unwrap_or_else(|| {
            if let Some(index) = nodes
                .iter()
                .position(|(_, node)| matches!(node, SetupNode::Adopt))
            {
                index
            } else if draft.profiles.adopted != current.adopted && draft.review_issue().is_none() {
                nodes
                    .iter()
                    .position(|(_, node)| matches!(node, SetupNode::Review))
                    .unwrap_or(0)
            } else if matches!(reconciliation, Reconciliation::New { .. })
                && !draft.profiles.keep_original_in_place
                && draft.profiles.archive.is_none()
            {
                0
            } else {
                nodes
                    .iter()
                    .position(
                        |(_, node)| matches!(node, SetupNode::Profile(name) if name == initial),
                    )
                    .unwrap_or(0)
            }
        });
        let (index, node) = choose_node("Setup tree", nodes, default)?;
        selected = Some(index);
        match node {
            SetupNode::Reconcile => reconcile(paths, &mut draft)?,
            SetupNode::GitHubCli => reconcile_gh(paths, &mut draft)?,
            SetupNode::Adopt => {
                if adopt_profile(paths, &mut draft, &discovered)? {
                    selected = None;
                }
            }
            SetupNode::Profile(name) => edit_profile(paths, git, &mut draft, &name)?,
            SetupNode::AddProfile => {
                let name =
                    terminal::validated_input("New profile name (blank to go back)", "", |name| {
                        if name.is_empty() {
                            return Ok(());
                        }
                        profiles::validate_name(name)?;
                        ensure!(
                            !draft.profiles.entries.contains_key(name),
                            "That profile is already in the setup tree."
                        );
                        Ok(())
                    })?;
                if !name.is_empty() {
                    draft.stage_profile(&name);
                    edit_profile(paths, git, &mut draft, &name)?;
                }
            }
            SetupNode::PathHelp => {
                terminal::show_path_help(&paths.exe)?;
                terminal::choice("PATH help", &["Back to setup tree"])?;
            }
            SetupNode::Review => {
                if let Some(issue) = draft.review_issue() {
                    eprintln!("{issue}");
                    continue;
                }
                let mut desired = draft.profiles.clone();
                desired.share_accounts(&paths.global)?;
                let movement = if let Some((name, movement)) = &draft.gh_move {
                    desired
                        .entries
                        .get_mut(name)
                        .context("The GitHub CLI destination profile is missing.")?
                        .gh_isolated = true;
                    Some(movement.clone())
                } else {
                    None
                };
                let plan = match store.edit_with_gh(paths, desired.clone(), movement) {
                    Ok(plan) => plan,
                    Err(error) => {
                        eprintln!("Cannot review this setup plan: {error:#}");
                        continue;
                    }
                };
                if plan.is_empty() {
                    println!("No profile changes to apply.");
                    if desired.entries.values().any(|profile| profile.gh_isolated) {
                        return Ok(Some(plan));
                    }
                    continue;
                }
                for (name, root, route) in desired.routes() {
                    println!(
                        "  {name} / {}: {} <{}>",
                        root.display(),
                        route.name,
                        route.email
                    );
                    if let Some(rule) = desired.adopted.get(root) {
                        let action = if rule.in_place {
                            "Manage in place and preserve original Git settings in"
                        } else {
                            "Leave existing Git settings untouched in"
                        };
                        println!("    {action} {}", rule.file.display());
                    }
                    for (host, account) in &route.accounts {
                        println!("    {host}: {} ({})", account.user, account.method.label());
                    }
                }
                for (name, profile) in desired
                    .entries
                    .iter()
                    .filter(|(_, profile)| profile.gh_isolated)
                {
                    println!(
                        "  {name}: use a separate GitHub CLI config when signed in; otherwise use global."
                    );
                    if draft
                        .gh_move
                        .as_ref()
                        .is_none_or(|(target, _)| target != name)
                        && gh_cli::active_config(profile.gh_dir(paths, name).as_deref())?.is_none()
                    {
                        println!(
                            "    After applying and enabling profile-aware `gh`, run `gh auth login` from a {name} directory."
                        );
                    }
                }
                plan.show();
                if terminal::confirm("Apply all profile changes as one setup revision?")? {
                    let result = draft.changed_accounts().into_iter().try_for_each(
                        |(name, host, account)| {
                            if account.method == Method::Gh
                                && draft.gh_move.as_ref().is_some_and(|(target, _)| target == name)
                            {
                                return auth::verify_github_account(host, &account.user, None)
                                    .context("Sign in globally before staging the move, or move the config first and add this Git credential route afterward");
                            }
                            let directory = desired.entries[name].gh_dir(paths, name);
                            auth::setup(&account.method, host, &account.user, directory.as_deref())
                                .with_context(|| format!("Set up credentials for {host}"))
                        },
                    );
                    if let Err(error) = result {
                        eprintln!(
                            "{error:#}. Profile changes were not applied; revise the credential branch or cancel."
                        );
                        continue;
                    }
                    return Ok(Some(plan));
                }
            }
            SetupNode::Cancel => {
                println!("Setup canceled; Git configuration was not changed.");
                return Ok(None);
            }
        }
    }
}

impl<'a> Draft<'a> {
    fn new(original: &'a Profiles, initial: &str, reconciliation: Reconciliation) -> Self {
        let mut draft = Self {
            original,
            profiles: original.clone(),
            reconciliation,
            gh_move: None,
        };
        draft.stage_profile(initial);
        draft
    }

    fn stage_profile(&mut self, name: &str) {
        self.profiles
            .entries
            .entry(name.to_owned())
            .or_default();
    }

    fn can_adopt(&self, root: &Path) -> bool {
        !self
            .profiles
            .routes()
            .any(|(_, existing, _)| existing.starts_with(root) || root.starts_with(existing))
    }

    fn stage_adoption(&mut self, name: &str, root: &Path, rule: &Adopted) -> Result<()> {
        profiles::validate_name(name)?;
        ensure!(
            self.can_adopt(root),
            "This directory overlaps a managed or staged route."
        );
        self.stage_profile(name);
        self.profiles
            .entries
            .get_mut(name)
            .context("Draft profile is missing")?
            .routes
            .insert(root.to_path_buf(), rule.route());
        self.profiles
            .adopted
            .insert(root.to_path_buf(), rule.clone());
        self.profiles.keep_original_in_place = true;
        self.profiles.archive = None;
        Ok(())
    }

    fn discard(&mut self, name: &str) {
        if self
            .gh_move
            .as_ref()
            .is_some_and(|(target, _)| target == name)
        {
            self.gh_move = None;
        }
        if let Some(profile) = self.profiles.entries.get(name) {
            for root in profile.routes.keys() {
                if let Some(rule) = self.original.adopted.get(root) {
                    self.profiles.adopted.insert(root.clone(), rule.clone());
                } else {
                    self.profiles.adopted.remove(root);
                }
            }
        }
        if let Some(original) = self.original.entries.get(name) {
            self.profiles
                .entries
                .insert(name.to_owned(), original.clone());
        } else {
            self.profiles.entries.remove(name);
        }
    }

    fn tree(&self, discovered: &Discovery) -> Vec<(String, SetupNode)> {
        let mut nodes = Vec::new();
        if !matches!(self.reconciliation, Reconciliation::None) {
            let scope = match (&self.profiles.archive, self.profiles.keep_original_in_place) {
                (_, true) => "keep original settings in place",
                (Some(archive), _) if archive.work_only => "load original settings in work only",
                (Some(_), _) => "keep original settings global in archive",
                _ => "decision required",
            };
            nodes.push((
                format!("|-- Reconcile Git configuration [{scope}]"),
                SetupNode::Reconcile,
            ));
        }
        let pending = discovered
            .candidates
            .keys()
            .filter(|root| self.can_adopt(root))
            .count();
        if pending > 0 {
            nodes.push((
                format!("|-- Adopt existing Git profiles [{pending} available]"),
                SetupNode::Adopt,
            ));
        }
        nodes.extend(self.profiles.entries.iter().map(|(name, profile)| {
            let status = if profile.routes.is_empty() {
                "directory required".into()
            } else {
                format!(
                    "{} configured {}",
                    profile.routes.len(),
                    if profile.routes.len() == 1 {
                        "directory"
                    } else {
                        "directories"
                    }
                )
            };
            (
                format!("|-- Profile: {name} [{status}]"),
                SetupNode::Profile(name.clone()),
            )
        }));
        nodes.extend([
            ("|-- Add profile".into(), SetupNode::AddProfile),
            (
                match &self.gh_move {
                    Some((name, _)) => {
                        format!("|-- Reconcile GitHub CLI configuration [move to {name}]")
                    }
                    None => "|-- Reconcile GitHub CLI configuration".into(),
                },
                SetupNode::GitHubCli,
            ),
            (
                "|-- Review all profiles and apply".into(),
                SetupNode::Review,
            ),
            ("|-- PATH help".into(), SetupNode::PathHelp),
            ("`-- Cancel setup".into(), SetupNode::Cancel),
        ]);
        nodes
    }

    fn review_issue(&self) -> Option<String> {
        if self.profiles.entries.is_empty() {
            return Some("Add a profile before reviewing setup.".into());
        }
        if let Some((name, _)) = self
            .profiles
            .entries
            .iter()
            .find(|(_, profile)| profile.routes.is_empty())
        {
            return Some(format!(
                "Add a directory to {name}, or discard it from the setup tree."
            ));
        }
        if matches!(self.reconciliation, Reconciliation::New { .. })
            && self.profiles.archive.is_none()
            && !self.profiles.keep_original_in_place
        {
            return Some(
                "Choose how to preserve the existing Git config before applying setup.".into(),
            );
        }
        if self
            .profiles
            .archive
            .as_ref()
            .is_some_and(|archive| archive.work_only)
            && !self.profiles.entries.contains_key("work")
        {
            return Some(
                "Add a work profile or choose global scope for the original Git config.".into(),
            );
        }
        None
    }

    fn changed_accounts(&self) -> Vec<(&str, &str, &Account)> {
        let mut accounts = Vec::new();
        for (name, root, route) in self.profiles.routes() {
            let original = self
                .original
                .entries
                .get(name)
                .and_then(|profile| profile.routes.get(root));
            for (host, account) in &route.accounts {
                let item = (name, host.as_str(), account);
                if original.and_then(|route| route.accounts.get(host)) != Some(account)
                    && !accounts.contains(&item)
                {
                    accounts.push(item);
                }
            }
        }
        accounts
    }
}

fn reconcile_gh(paths: &Paths, draft: &mut Draft<'_>) -> Result<()> {
    enum Choice {
        Keep,
        Move,
        Enable,
        Back,
    }

    let global = gh_cli::global_config(paths)?;
    let mut options = vec![(
        "Keep the global GitHub CLI config as-is".into(),
        Choice::Keep,
    )];
    if let Some(global) = &global {
        println!(
            "Detected GitHub CLI config at {} (credentials hidden).",
            global.display()
        );
        options.push((
            "Move the global GitHub CLI config to a profile".into(),
            Choice::Move,
        ));
    }
    options.extend([
        (
            "Use a separate GitHub CLI login for a profile".into(),
            Choice::Enable,
        ),
        ("Back to setup tree".into(), Choice::Back),
    ]);
    let (_, choice) = choose_node("Reconcile GitHub CLI configuration", options, 0)?;
    match choice {
        Choice::Keep => {
            draft.gh_move = None;
            println!(
                "The global GitHub CLI config stays untouched. Profiles without a separate login use it."
            );
        }
        Choice::Back => {}
        Choice::Move | Choice::Enable => {
            let mut profiles = vec![("Back to setup tree".into(), None)];
            profiles.extend(
                draft
                    .profiles
                    .entries
                    .iter()
                    .filter(|(_, profile)| !profile.routes.is_empty())
                    .map(|(name, _)| (name.clone(), Some(name.clone()))),
            );
            if profiles.len() == 1 {
                println!("Add or adopt a profile directory first.");
                return Ok(());
            }
            let (_, Some(name)) = choose_node("Select a profile", profiles, 0)? else {
                return Ok(());
            };
            if matches!(choice, Choice::Move) {
                let source = global.context("The global GitHub CLI config was not found.")?;
                match ConfigMove::prepare(paths, &source, &name) {
                    Ok(movement) => {
                        movement.show();
                        draft.gh_move = Some((name, movement));
                    }
                    Err(error) => eprintln!("Cannot move the GitHub CLI config: {error:#}"),
                }
            } else {
                if draft
                    .gh_move
                    .as_ref()
                    .is_some_and(|(target, _)| target == &name)
                {
                    draft.gh_move = None;
                }
                draft
                    .profiles
                    .entries
                    .get_mut(&name)
                    .context("The chosen profile is missing.")?
                    .gh_isolated = true;
                println!(
                    "Staged a separate GitHub CLI config for {name} without importing the global config."
                );
            }
        }
    }
    Ok(())
}

fn reconcile(paths: &Paths, draft: &mut Draft<'_>) -> Result<()> {
    enum Choice {
        Back,
        InPlace,
        Archive { work_only: bool },
    }
    let mut options = vec![("Back without changing scope".into(), Choice::Back)];
    if draft.reconciliation.can_keep_in_place() {
        options.push((
            "Keep original config and its includeIf rules in the global file (recommended)".into(),
            Choice::InPlace,
        ));
    }
    if matches!(draft.reconciliation, Reconciliation::New { .. })
        && draft.profiles.adopted.is_empty()
    {
        options.push((
            "Move the original config intact and keep its global scope".into(),
            Choice::Archive { work_only: false },
        ));
        if draft.profiles.entries.contains_key("work") {
            options.push((
                "Move the original config intact and load it only under work roots".into(),
                Choice::Archive { work_only: true },
            ));
        }
    }
    let (_, choice) = choose_node("Setup > Reconcile Git configuration", options, 0)?;
    let work_only = match choice {
        Choice::Back => return Ok(()),
        Choice::InPlace => {
            draft.profiles.keep_original_in_place = true;
            draft.profiles.archive = None;
            println!(
                "Original settings and includeIf rules will stay in {}. Managed routes will be added after them.",
                paths.global.display()
            );
            return Ok(());
        }
        Choice::Archive { work_only } => work_only,
    };
    if work_only {
        println!(
            "Outside the work roots the original settings will no longer be loaded from {}.",
            paths.global.display()
        );
    } else {
        println!("The original file will still be included globally, before managed routes.");
    }
    let suffix = if work_only {
        ".gitprofilemanager-original-work"
    } else {
        ".gitprofilemanager-original"
    };
    draft.profiles.keep_original_in_place = false;
    draft.profiles.archive = Some(Archive {
        path: profiles::sibling(&paths.global, suffix)?,
        work_only,
    });
    Ok(())
}

fn adopt_profile(paths: &Paths, draft: &mut Draft<'_>, discovery: &Discovery) -> Result<bool> {
    let mut options = vec![("Back to setup tree".into(), None)];
    for (root, candidate) in &discovery.candidates {
        if draft.can_adopt(root) {
            let rule = &candidate.rule;
            options.push((
                format!("Adopt {} (from {})", root.display(), rule.file.display()),
                Some((root, rule)),
            ));
        }
    }
    let (_, Some((root, rule))) = choose_node("Setup > Adopt existing Git profiles", options, 0)?
    else {
        return Ok(false);
    };
    let suggested = rule.suggested_profile(&paths.global);
    let name = if suggested.is_empty() {
        terminal::validated_input(
            "Profile name for the existing Git route (blank to go back)",
            "",
            |name| {
                if name.is_empty() {
                    Ok(())
                } else {
                    profiles::validate_name(name)
                }
            },
        )?
    } else {
        suggested.to_owned()
    };
    if name.is_empty() {
        return Ok(false);
    }

    let mut rule = rule.clone();
    rule.in_place = match terminal::choice_at(
        &format!("How should gpm manage {}?", rule.file.display()),
        &[
            "Manage the original file in place; keep the original settings",
            "Leave the original file untouched; write changes to a separate include",
            "Back to setup tree",
        ],
        0,
    )? {
        0 => true,
        1 => false,
        _ => return Ok(false),
    };
    draft.stage_adoption(&name, root, &rule)?;
    println!(
        "Staged {name} using its existing author and authentication configuration. Review to adopt it; no setup or login is needed for this route."
    );
    Ok(true)
}

fn edit_profile(paths: &Paths, git: &Git, draft: &mut Draft<'_>, name: &str) -> Result<()> {
    let mut selected = 0;
    loop {
        let profile = &draft.profiles.entries[name];
        let mut nodes = vec![(
            "|-- Add or register a directory".into(),
            ProfileNode::AddDirectory,
        )];
        nodes.extend(profile.routes.iter().map(|(root, route)| {
            (
                format!(
                    "|-- {} [{} <{}>; {} account(s)]",
                    root.display(),
                    route.name,
                    route.email,
                    route.accounts.len()
                ),
                ProfileNode::Directory(root.clone()),
            )
        }));

        nodes.extend(profile.routes.keys().filter_map(|root| {
            let rule = draft.profiles.adopted.get(root)?;
            (!rule.in_place).then(|| {
                (
                    format!("|-- Take ownership of {}", rule.file.display()),
                    ProfileNode::OwnSource(root.clone()),
                )
            })
        }));
        if draft.original.entries.get(name) != Some(profile)
            || profile
                .routes
                .keys()
                .any(|root| draft.original.adopted.get(root) != draft.profiles.adopted.get(root))
        {
            nodes.push((
                "|-- Discard this profile's draft changes".into(),
                ProfileNode::Discard,
            ));
        }
        nodes.push(("`-- Back to setup tree".into(), ProfileNode::Back));
        let (index, node) = choose_node(&format!("Setup > Profile: {name}"), nodes, selected)?;
        selected = index;
        let root = match node {
            ProfileNode::AddDirectory => {
                let prompt = format!(
                    "Directory for {name} (choose an existing or new path; blank to go back)"
                );
                let input = terminal::validated_input(&prompt, "", |value| {
                    if !value.is_empty() {
                        validate_root(paths, &draft.profiles, name, value)?;
                    }
                    Ok(())
                })?;
                if input.is_empty() {
                    continue;
                }
                validate_root(paths, &draft.profiles, name, &input)?
            }
            ProfileNode::Directory(root) => root,
            ProfileNode::OwnSource(root) => {

                let rule = draft
                    .profiles
                    .adopted
                    .get_mut(&root)
                    .context("The adopted profile source is missing.")?;
                println!(
                    "Staged {} for in-place management. The original settings will be kept and no files change until you apply the review.",
                    rule.file.display()
                );
                rule.in_place = true;
                continue;
            }
            ProfileNode::Discard => {
                draft.discard(name);
                return Ok(());
            }
            ProfileNode::Back => return Ok(()),
        };
        if let Some(route) = edit_route(git, name, &root, &profile.routes)? {
            draft
                .profiles
                .entries
                .get_mut(name)
                .context("Draft profile is missing")?
                .routes
                .insert(root, route);
        }
    }
}

fn validate_root(paths: &Paths, profiles: &Profiles, name: &str, value: &str) -> Result<PathBuf> {
    let root = paths.user_path(Path::new(value))?;
    ensure!(
        root.parent().is_some()
            && root != paths.home
            && !paths.state.starts_with(&root)
            && !root.starts_with(&paths.state),
        "Select a specific repository directory, not HOME, the state directory, or one of its parents."
    );
    ensure!(
        !matches!(Image::capture(&root)?, Image::File { .. }),
        "The route location is a file, not a directory."
    );
    ensure!(
        !profiles.adopted.contains_key(&root) || profiles.has_route(&root),
        "Use Adopt existing Git profiles to restore the original rule for this directory."
    );
    profiles.validate_root(name, &root)?;
    Ok(root)
}

fn edit_route(
    git: &Git,
    profile: &str,
    root: &Path,
    routes: &BTreeMap<PathBuf, Route>,
) -> Result<Option<Route>> {
    let existing = routes.get(root);
    let mut author_ready = existing.is_some();
    let mut route = match existing {
        Some(route) => route.clone(),
        None => Route {
            identity: None,
            name: git
                .config(None, &["--global", "--includes", "--get", "user.name"])?
                .unwrap_or_default(),
            email: git
                .config(None, &["--global", "--includes", "--get", "user.email"])?
                .unwrap_or_default(),
            accounts: BTreeMap::new(),
            settings: BTreeMap::new(),
        },
    };

    if existing.is_none() && !routes.is_empty() {
        let mut identities: Vec<&Route> = Vec::new();
        for candidate in routes.values() {
            if !identities.iter().any(|other| {
                other.identity == candidate.identity
                    && other.name == candidate.name
                    && other.email == candidate.email
            }) {
                identities.push(candidate);
            }
        }
        let mut labels = identities
            .iter()
            .map(|route| {
                format!(
                    "Reuse {}: {} <{}>",
                    route.identity.as_deref().unwrap_or("profile identity"),
                    route.name,
                    route.email
                )
            })
            .collect::<Vec<_>>();
        labels.push("Create a new named identity".into());
        labels.push("Back without adding this directory".into());
        let selected = terminal::choice_at("Existing identities in this profile", &labels, 0)?;
        if selected < identities.len() {
            let chosen = identities[selected];
            route.identity = chosen.identity.clone();
            route.name = chosen.name.clone();
            route.email = chosen.email.clone();
            author_ready = true;
        } else if selected == identities.len() {
            route.identity = Some(new_identity_name(routes)?);
        } else {
            return Ok(None);
        }
    }
    loop {
        let author = if author_ready {
            format!("{} <{}>", route.name, route.email)
        } else {
            "required".into()
        };
        let nodes = vec![
            (
                format!("|-- Git author identity [{author}]"),
                RouteNode::Author,
            ),
            (
                format!(
                    "|-- Provider accounts [optional; {} configured]",
                    route.accounts.len()
                ),
                RouteNode::Credentials,
            ),
            ("|-- Save directory to draft".into(), RouteNode::Save),
            (
                "`-- Back without saving directory changes".into(),
                RouteNode::Back,
            ),
        ];
        let (_, node) = choose_node(
            &format!("Setup > Profile: {profile} > Directory: {}", root.display()),
            nodes,
            if author_ready { 2 } else { 0 },
        )?;
        match node {
            RouteNode::Author => {
                let name = terminal::required_input("Git author name", &route.name, |value| {
                    profiles::validated_value(value, "Git author name")
                })?;
                let email = terminal::required_input("Git author email", &route.email, |value| {
                    profiles::validated_value(value, "Git author email")
                })?;

                if routes.iter().any(|(other_root, other)| {
                    other_root != root
                        && other.identity == route.identity
                        && (other.name != name || other.email != email)
                }) {
                    println!(
                        "This author differs from the shared identity; choose a new identity name."
                    );
                    route.identity = Some(new_identity_name(routes)?);
                }
                route.name = name;
                route.email = email;
                author_ready = true;
            }
            RouteNode::Credentials => edit_accounts(&mut route.accounts)?,
            RouteNode::Save if author_ready => return Ok(Some(route)),
            RouteNode::Save => {
                eprintln!("Complete Git author identity before saving this directory.")
            }
            RouteNode::Back => return Ok(None),
        }
    }
}

fn validate_identity_name(routes: &BTreeMap<PathBuf, Route>, name: &str) -> Result<()> {
    profiles::validate_name(name)?;
    ensure!(
        !routes
            .values()
            .any(|route| route.identity.as_deref() == Some(name)),
        "That identity name is already used in this profile. Select it from the existing identities instead."
    );
    Ok(())
}

fn new_identity_name(routes: &BTreeMap<PathBuf, Route>) -> Result<String> {
    terminal::required_input("New identity name (config filename suffix)", "", |name| {
        validate_identity_name(routes, name)
    })
}

fn edit_accounts(accounts: &mut BTreeMap<String, Account>) -> Result<()> {
    loop {
        let mut hosts = accounts.keys().cloned().collect::<Vec<_>>();
        let mut labels = hosts
            .iter()
            .map(|host| format!("|-- {host} ({})", accounts[host].method.label()))
            .collect::<Vec<_>>();
        labels.extend([
            "|-- Add provider account".into(),
            "`-- Back to directory".into(),
        ]);
        let index = terminal::choice_at("Provider accounts", &labels, labels.len() - 1)?;
        if index == labels.len() - 1 {
            return Ok(());
        }
        let host = if index < hosts.len() {
            hosts.swap_remove(index)
        } else {
            terminal::required_input("Provider hostname", "github.com", |host| {
                profiles::validate_host(&host.to_ascii_lowercase())
            })?
            .to_ascii_lowercase()
        };
        let method = match terminal::choice(
            "HTTPS credentials for this host",
            &[
                "Leave existing selection unchanged",
                "GitHub CLI / Keychain (recommended for GitHub and GHES)",
                "Plain Git / Git Credential Manager (provider OAuth where supported)",
                "Plain Git / macOS Keychain (provider token flow)",
                "Remove this managed credential route",
            ],
        )? {
            0 => continue,
            1 => Method::Gh,
            2 => Method::Manager,
            3 => Method::Keychain,
            _ => {
                accounts.remove(&host);
                continue;
            }
        };
        let previous = accounts
            .get(&host)
            .map(|account| account.user.as_str())
            .unwrap_or_default();
        let user = terminal::required_input(
            "Provider account name (not a password or token)",
            previous,
            |user| profiles::validated_value(user, "provider account name"),
        )?;
        accounts.insert(host, Account { user, method });
    }
}

fn choose_node<T>(title: &str, nodes: Vec<(String, T)>, selected: usize) -> Result<(usize, T)> {
    let labels = nodes.iter().map(|(label, _)| label).collect::<Vec<_>>();
    let selected = terminal::choice_at(title, &labels, selected.min(labels.len() - 1))?;
    let (_, node) = nodes
        .into_iter()
        .nth(selected)
        .context("Unknown setup tree selection")?;
    Ok((selected, node))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_names_reject_duplicates_and_unsafe_filenames() {
        let original = Profiles::default();
        let mut draft = Draft::new(&original, "personal", Reconciliation::None);
        add_route(&mut draft, "personal", Path::new("/test"));
        let routes = &mut draft.profiles.entries.get_mut("personal").unwrap().routes;
        routes.values_mut().next().unwrap().identity = Some("side-project".into());
        assert!(validate_identity_name(routes, "side-project").is_err());
        assert!(validate_identity_name(routes, "../personal").is_err());
        assert!(validate_identity_name(routes, "new-identity").is_ok());
    }

    fn add_route(draft: &mut Draft<'_>, name: &str, home: &Path) {
        draft.profiles.entries.get_mut(name).unwrap().routes.insert(
            home.join(name),
            Route {
                identity: None,
                name: name.into(),
                email: format!("{name}@example.test"),
                accounts: BTreeMap::new(),
                settings: BTreeMap::new(),
            },
        );
    }

    #[test]
    fn completed_profiles_share_one_review_and_configuration_revision() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let home = sandbox.path().canonicalize()?;
        let paths = Paths {
            global: home.join(".gitconfig"),
            state: home.join("state"),
            exe: home.join("gpm"),
            home,
        };
        let current = Profiles::default();
        let mut draft = Draft::new(&current, "work", Reconciliation::None);
        assert_eq!(draft.profiles.entries.len(), 1);
        assert!(draft.review_issue().unwrap().contains("work"));
        add_route(&mut draft, "work", &paths.home);
        draft.stage_profile("personal");
        assert!(draft.review_issue().unwrap().contains("personal"));
        add_route(&mut draft, "personal", &paths.home);
        assert!(draft.review_issue().is_none());
        let store = Store::load(&paths)?;
        let plan = store.edit(&paths, draft.profiles)?;
        assert!(!paths.global.exists());
        assert!(!paths.state.exists());
        store.commit(plan)?;
        let store = Store::load(&paths)?;
        assert_eq!(store.revisions().count(), 1);
        assert_eq!(
            store
                .current()?
                .profiles
                .entries
                .into_keys()
                .collect::<Vec<_>>(),
            ["personal", "work"]
        );
        Ok(())
    }

    #[test]
    fn adopting_a_matching_profile_is_ready_for_review_without_credential_setup() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let home = sandbox.path().canonicalize()?;
        let paths = Paths {
            global: home.join(".gitconfig"),
            state: home.join("state"),
            exe: home.join("gpm"),
            home,
        };
        let root = paths.home.join("work");
        let target = paths.home.join(".gitconfig-work");
        let original =
            b"# existing routes\n[includeIf \"gitdir:~/work/\"]\n\tpath = .gitconfig-work\n";
        let settings = b"[user]\n\tname = Existing Author\n\temail = existing@example.test\n[credential]\n\thelper = osxkeychain\n";
        std::fs::write(&paths.global, original)?;
        std::fs::write(&target, settings)?;
        let store = Store::load(&paths)?;
        let current = store.current()?.profiles;
        let git = Git::find()?;
        let discovery = crate::adopt::discover(&paths, &git, &store.original()?, &current)?;
        let rule = &discovery.candidates[&root].rule;
        let mut draft = Draft::new(&current, "work", Reconciliation::New { has_gitdir: true });
        assert!(
            draft
                .tree(&discovery)
                .iter()
                .any(|(_, node)| matches!(node, SetupNode::Adopt))
        );
        draft.stage_adoption(rule.suggested_profile(&paths.global), &root, rule)?;
        assert!(draft.review_issue().is_none());
        assert!(draft.changed_accounts().is_empty());
        assert!(
            !draft
                .tree(&discovery)
                .iter()
                .any(|(_, node)| matches!(node, SetupNode::Adopt))
        );
        let plan = store.edit(&paths, draft.profiles)?;
        assert_eq!(
            plan.changes().map(|(path, _)| path).collect::<Vec<_>>(),
            [&paths.global]
        );
        store.commit(plan)?;

        let store = Store::load(&paths)?;
        store.verify()?;
        let current = store.current()?.profiles;
        assert_eq!(
            current
                .matching(&root)
                .map(|(name, _, route)| (name, route.email.as_str())),
            Some(("work", "existing@example.test"))
        );

        assert_eq!(
            std::fs::read(&paths.global)?,
            [profiles::MANAGED_HEADER.as_bytes(), original].concat()
        );
        assert_eq!(std::fs::read(&target)?, settings);
        assert!(store.edit(&paths, current)?.is_empty());
        Ok(())
    }

    #[test]
    fn discarding_an_unconfigured_profile_keeps_other_drafts() {
        let original = Profiles::default();
        let mut draft = Draft::new(&original, "work", Reconciliation::None);
        draft.stage_profile("personal");
        add_route(&mut draft, "personal", Path::new("/test"));
        draft.discard("work");
        assert!(draft.review_issue().is_none());
        assert_eq!(
            draft.profiles.entries.into_keys().collect::<Vec<_>>(),
            ["personal"]
        );
    }
}
