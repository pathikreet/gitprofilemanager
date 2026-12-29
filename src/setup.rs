use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub const GIT_PROFILE_PRIORITY: &str = "Git profile priority";
pub const PRIORITISE_PROFILE_SETTINGS: &str = "Prioritise profile settings";

use anyhow::{Context, Result, ensure};

use crate::{
    adopt::{Adopted, Discovery},
    auth,
    common::{files::Image, git::Git, paths::Paths, terminal},
    gh_cli::{self, ConfigMove},
    profiles::{self, Account, Archive, Method, Profiles, Route},
    state::{Plan, Store},
    ui::{Cancelled, MenuLayout, Row, Selection, Ui},
};

mod getting_started;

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
    allow_insecure_gh_token_file: bool,
}

#[derive(Clone, PartialEq, Eq)]
enum SetupNode {
    Reconcile,

    GitProfilePriority,
    GitHubCli,

    Adopt,
    Profile(String),
    AddDirectory(String),
    Directory(String, PathBuf),

    OwnSource(String, PathBuf),
    Discard(String),
    AddProfile,

    PathHelp,
    Review,
    Cancel,
}

enum RouteNode {
    Author,
    Credentials,
    Save,
    Back,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReviewMode {
    Guided,
    Tree,
}

enum ReviewOutcome {
    Approved(Box<Plan>),
    Advanced,
}

pub struct Options<'a> {
    pub initial: &'a str,

    pub reconciliation: Reconciliation,
    pub allow_insecure_gh_token_file: bool,
}

pub fn wizard(
    ui: &mut Ui,
    paths: &Paths,
    git: &Git,
    store: &Store,
    current: &Profiles,
    options: Options<'_>,

    discovered: &Discovery,
) -> Result<Option<Plan>> {

    let result = if current.entries.is_empty() {
        getting_started::run(ui, paths, git, store, current, options, discovered)
    } else {
        let mut draft = Draft::new(current, options.initial, options.reconciliation);
        draft.allow_insecure_gh_token_file = options.allow_insecure_gh_token_file;
        draft.run(
            ui,
            paths,
            git,
            store,
            options.initial,
            discovered,
        )
    };
    ui.suspend()?;
    match result {
        Ok(Some(plan)) => Ok(Some(plan)),
        Err(error) if !error.is::<Cancelled>() => Err(error),
        Ok(None) | Err(_) => {
            println!(
                "{}",
                terminal::Tone::Warning
                    .stdout("Setup canceled; Git configuration was not changed.")
            );
            Ok(None)
        }
    }
}

impl<'a> Draft<'a> {
    fn run(
        mut self,
        ui: &mut Ui,
        paths: &Paths,
        git: &Git,
        store: &Store,
        initial: &str,
        discovered: &Discovery,
    ) -> Result<Option<Plan>> {
        let mut expanded = BTreeSet::new();
        let mut selected = self
            .tree(discovered, &expanded)
            .into_iter()
            .map(|(_, node)| node)
            .find(|node| *node == SetupNode::Adopt)
            .unwrap_or_else(|| {
                if self
                    .profiles
                    .entries
                    .get(initial)
                    .is_some_and(|profile| profile.routes.is_empty())
                {
                    expanded.insert(initial.into());
                    SetupNode::AddDirectory(initial.into())
                } else if matches!(self.reconciliation, Reconciliation::New { .. })
                    && self.reconciliation_pending()
                {
                    SetupNode::Reconcile
                } else if self.profiles.entries.contains_key(initial) {
                    SetupNode::Profile(initial.into())
                } else {
                    SetupNode::Review
                }
            });
        if !self.original.entries.is_empty() && !terminal::on_path(&paths.exe) {
            ui.document(
                "Setup / PATH help",
                &terminal::path_help(&paths.exe)?,
                false,
            )?;
        }
        loop {
            let (rows, nodes): (Vec<_>, Vec<_>) =
                self.tree(discovered, &expanded).into_iter().unzip();
            let index = nodes.iter().position(|node| *node == selected).unwrap_or(0);

            let next = if selected == SetupNode::Adopt {
                "Reuse an existing Git profile, or add a folder to a draft profile.".into()
            } else {
                self.review_issue().unwrap_or_else(|| {
                    "Choose Review changes to check your draft before applying it.".into()
                })
            };
            let status = format!(
                "Next: {next}\nDraft only | Profiles: {} | Folders: {}",
                self.profiles.entries.len(),
                self.profiles.routes().count()
            );

            let previous = selected.clone();

            match ui.menu(
                "Setup / Configure profiles",
                &status,
                &rows,
                index,
                MenuLayout::SetupTree,
            )? {
                Selection::Back => selected = SetupNode::Cancel,
                Selection::Fold(index) => {
                    if let SetupNode::Profile(name) = &nodes[index] {
                        expanded.remove(name);
                    }
                    selected = nodes[index].clone();
                    continue;
                }
                Selection::Open(index) => selected = nodes[index].clone(),
            }
            match &selected {
                SetupNode::Reconcile => reconcile(ui, paths, &mut self)?,

                SetupNode::GitProfilePriority => self.configure_git_profile_priority(ui)?,

                SetupNode::GitHubCli => reconcile_gh(ui, paths, &mut self)?,
                SetupNode::Adopt => {
                    if let Some(name) = adopt_profile(ui, paths, &mut self, discovered, None)? {
                        expanded.insert(name.clone());
                        selected = SetupNode::Profile(name);
                    }
                }
                SetupNode::Profile(name) => {
                    expanded.insert(name.clone());
                    selected = SetupNode::AddDirectory(name.clone());
                }
                SetupNode::AddProfile => {
                    if let Some(name) = ui.input(
                        "Setup / Add profile",
                        "Profile name (lowercase letters, digits, hyphens or underscores)",
                        "",
                        |name| {
                            profiles::validate_name(name)?;
                            ensure!(
                                !self.profiles.entries.contains_key(name),
                                "That profile is already in the setup tree."
                            );
                            Ok(())
                        },
                    )? {
                        self.stage_profile(&name);
                        expanded.insert(name.clone());
                        selected = SetupNode::AddDirectory(name);
                    }
                }
                SetupNode::AddDirectory(name) => {
                    let title = format!("Setup / {name} / Add directory");
                    if let Some(input) = ui.input(
                        &title,
                        "Enter an existing or new directory path.",
                        "",
                        |value| validate_root(paths, &self.profiles, name, value).map(|_| ()),
                    )? {
                        let root = validate_root(paths, &self.profiles, name, &input)?;
                        if self.edit_directory(ui, git, name, &root)? {
                            selected = SetupNode::Directory(name.clone(), root);
                        }
                    }
                }
                SetupNode::Directory(name, root) => {
                    self.edit_directory(ui, git, name, root)?;
                }

                SetupNode::OwnSource(name, root) => {
                    let rule = self
                        .profiles
                        .adopted
                        .get_mut(root)
                        .context("The adopted profile source is missing.")?;
                    rule.in_place = true;
                    ui.document(
                        "Setup / Manage adopted file in place",
                        &format!("Staged {} for in-place management. The original settings will be kept and no files change until you apply the review.", rule.file.display()),
                        false,
                    )?;
                    selected = SetupNode::Directory(name.clone(), root.clone());
                }
                SetupNode::Discard(name) => {
                    if ui.confirm("Discard profile draft?", "Restore the last saved settings for this profile, or remove it if it is new.", "Discard this profile's draft")? {
                        self.discard(name);
                        expanded.remove(name);
                        selected = if self.profiles.entries.contains_key(name) {
                            SetupNode::Profile(name.clone())
                        } else {
                            SetupNode::AddProfile
                        };
                    }
                }
                SetupNode::PathHelp => {
                    ui.document(
                        "Setup / PATH help",
                        &terminal::path_help(&paths.exe)?,
                        false,
                    )?;
                }
                SetupNode::Review => {
                    if let Some(ReviewOutcome::Approved(plan)) =
                        self.review(ui, paths, store, ReviewMode::Tree)?
                    {
                        return Ok(Some(*plan));
                    }
                }
                SetupNode::Cancel => {
                    if confirm_cancel(ui)? {
                        return Ok(None);
                    }
                    selected = previous;
                }
            }
        }
    }

    fn configure_git_profile_priority(&mut self, ui: &mut Ui) -> Result<()> {
        let current = self.profiles.prefer_profile_config;
        let options = vec![
            (
                Row::new("Back", "Leave this draft setting unchanged."),
                current,
            ),
            (
                Row::new(
                    PRIORITISE_PROFILE_SETTINGS,
                    "In a profile folder, Git uses the name, email, and account set for that profile. Your global Git settings still apply where the profile has no setting.",
                ),
                true,
            ),
            (
                Row::new(
                    "Keep current include order",
                    "Leave the current priority unchanged. To undo an earlier change, use rollback.",
                ),
                false,
            ),
        ];
        if let Some((_, prefer)) = choose_node(
            ui,
            &format!("Setup / {GIT_PROFILE_PRIORITY}"),
            "Only applies to profiles whose Git config files GPM manages directly. Your GitHub CLI (gh) login stays the same.",
            options,
            0,
        )? {
            self.profiles.prefer_profile_config = prefer;
        }
        Ok(())
    }

    fn edit_directory(&mut self, ui: &mut Ui, git: &Git, name: &str, root: &Path) -> Result<bool> {
        if let Some(route) = edit_route(ui, git, name, root, &self.profiles.entries[name].routes)? {
            self.profiles
                .entries
                .get_mut(name)
                .context("Draft profile is missing")?
                .routes
                .insert(root.to_path_buf(), route);
            return Ok(true);
        }
        Ok(false)
    }

    fn review(
        &self,
        ui: &mut Ui,
        paths: &Paths,
        store: &Store,
        mode: ReviewMode,
    ) -> Result<Option<ReviewOutcome>> {

        let title = match mode {
            ReviewMode::Guided => "Getting Started / Step 5 of 5 / Review and apply",
            ReviewMode::Tree => "Setup / Review changes",
        };

        let prepared = self.prepare_review(paths, store);
        let mut rows = match &prepared {
            Ok((desired, plan)) if plan.is_empty() => {
                if desired.entries.values().any(|profile| profile.gh_isolated) {
                    let (_, plan) = prepared?;
                    return Ok(Some(ReviewOutcome::Approved(Box::new(plan))));
                }
                ui.document(
                    "Setup / Nothing to apply",
                    "The draft matches the saved configuration.",
                    false,
                )?;
                return Ok(None);
            }
            Ok((desired, plan)) => self.review_sections(paths, desired, plan)?,
            Err(error) => vec![Row::new("What needs attention", format!("{error:#}"))],
        };
        let approval = prepared.is_ok().then(|| {
            let index = rows.len();
            rows.push(Row::new(
                "Continue to approval",
                "Confirm on the next screen to save the reviewed profiles and update Git configuration.",
            ));
            index
        });
        let advanced = (mode == ReviewMode::Guided).then(|| {
            let index = rows.len();
            rows.push(Row::new(
                "Open advanced setup",
                "Add more profiles or edit the full draft in the setup tree.",
            ));
            index
        });
        let subtitle = if prepared.is_ok() {
            "Nothing has been applied. Open a section to see the details, or go back to edit."
        } else {
            "Setup can't be applied yet. Open the issue for details, or go back to edit."
        };
        let mut selected = 0;
        loop {
            let Selection::Open(index) =
                ui.menu(title, subtitle, &rows, selected, MenuLayout::Review)?
            else {
                return Ok(None);
            };
            selected = index;
            if Some(index) == advanced {
                return Ok(Some(ReviewOutcome::Advanced));
            }
            if Some(index) == approval {
                if ui.confirm(
                    "Apply changes?",
                    "This saves the reviewed profiles and updates Git configuration.",
                    "Apply changes",
                )? {
                    break;
                }
            } else {
                let row = &rows[index];
                ui.document(&format!("{title} / {}", row.label), &row.detail, false)?;
            }
        }

        let (desired, plan) = prepared?;
        let accounts = self.changed_accounts();
        if !accounts.is_empty() {
            let result =
                accounts.into_iter().try_for_each(|(name, host, account)| {
                    if account.method == Method::Gh
                        && self.gh_move.as_ref().is_some_and(|(target, _)| target == name)
                    {
                        return auth::verify_github_account(
                            host,
                            &account.user,
                            None,
                            self.allow_insecure_gh_token_file,
                        )
                            .context("Sign in globally before staging the move, or move the config first and add this Git credential route afterward");
                    }
                    let directory = desired.entries[name].gh_dir(paths, name);
                    auth::setup(
                        ui,
                        &account.method,
                        host,
                        &account.user,
                        directory.as_deref(),
                        self.allow_insecure_gh_token_file,
                    )
                        .with_context(|| format!("Set up credentials for {host}"))
                });
            if let Err(error) = result {
                if error.is::<Cancelled>() {
                    return Err(error);
                }
                ui.document("Setup / Credentials not ready", &format!("{error:#}\n\nProfile changes were not applied. Edit the provider account or cancel setup."), false)?;
                return Ok(None);
            }
        }
        Ok(Some(ReviewOutcome::Approved(Box::new(plan))))
    }

    fn prepare_review(&self, paths: &Paths, store: &Store) -> Result<(Profiles, Plan)> {
        if let Some(issue) = self.review_issue() {
            anyhow::bail!("{issue}");
        }
        let mut desired = self.profiles.clone();
        let movement = if let Some((name, movement)) = &self.gh_move {
            desired
                .entries
                .get_mut(name)
                .context("The GitHub CLI destination profile is missing.")?
                .gh_isolated = true;
            Some(movement.clone())
        } else {
            None
        };
        desired.share_accounts(&paths.global)?;
        let plan = store.edit_with_gh(paths, desired.clone(), movement)?;
        Ok((desired, plan))
    }

    fn review_sections(&self, paths: &Paths, desired: &Profiles, plan: &Plan) -> Result<Vec<Row>> {
        let mut folders = Vec::new();
        for (name, root, route) in desired.routes() {
            if !folders.is_empty() {
                folders.push(String::new());
            }
            folders.push(format!("{name} / {}", path_label(paths, root)));
            folders.push(format!("Commit author: {} <{}>", route.name, route.email));
            if let Some(rule) = desired.adopted.get(root) {
                let action = if rule.in_place {
                    "Manage in place and preserve original Git settings in"
                } else {
                    "Leave existing Git settings untouched in"
                };
                folders.push(format!("{action} {}", path_label(paths, &rule.file)));
            }
            for (host, account) in &route.accounts {
                folders.push(format!(
                    "Git HTTPS sign-in for {host}: {} ({})",
                    account.user,
                    account.method.label()
                ));
            }
        }

        let mut git = Vec::new();
        if let Some(scope) = scope_label(desired) {
            git.push(scope);
        }
        git.push(if desired.prefer_profile_config {
            "Use profile settings first in matching folders and keep global settings as a fallback."
        } else if self.original.prefer_profile_config {
            "Keep the current priority and stop automatically moving profile settings ahead of global defaults."
        } else {
            "Keep the current priority of Git settings."
        });

        let mut github = Vec::new();
        for (name, profile) in desired
            .entries
            .iter()
            .filter(|(_, profile)| profile.gh_isolated)
        {
            github.push(format!(
                "{name}: use a separate GitHub CLI config when signed in; otherwise use global."
            ));
            if self
                .gh_move
                .as_ref()
                .is_some_and(|(target, _)| target == name)
            {
                github.push(format!(
                    "Move the existing global GitHub CLI config to {name}."
                ));
            } else if gh_cli::active_config(profile.gh_dir(paths, name).as_deref())?.is_none() {
                github.push(format!("After applying and enabling profile-aware `gh`, run `gh auth login` from a {name} directory."));
            }
        }
        if github.is_empty() {
            github.push("Keep GitHub CLI sign-in as it is.".into());
        }

        Ok(vec![
            Row::new("Profiles and folders", folders.join("\n")),
            Row::new("Git settings", git.join("\n\n")),
            Row::new("GitHub CLI sign-in", github.join("\n")),
            Row::new("Files and folders to change", plan.summary().join("\n")),
        ])
    }

    fn new(original: &'a Profiles, initial: &str, reconciliation: Reconciliation) -> Self {
        let mut draft = Self::from_saved(original, reconciliation);
        draft.stage_profile(initial);
        draft
    }

    fn from_saved(original: &'a Profiles, reconciliation: Reconciliation) -> Self {
        Self {
            original,
            profiles: original.clone(),
            reconciliation,
            gh_move: None,
            allow_insecure_gh_token_file: false,
        }
    }

    fn stage_profile(&mut self, name: &str) {
        self.profiles.entries.entry(name.to_owned()).or_default();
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

    fn tree(&self, discovered: &Discovery, expanded: &BTreeSet<String>) -> Vec<(Row, SetupNode)> {
        let mut nodes = Vec::new();

        let pending = discovered
            .candidates
            .keys()
            .filter(|root| self.can_adopt(root))
            .count();
        if pending > 0 {
            nodes.push((
                Row::new(format!("Adopt existing Git profiles [{pending}]"), "Reuse a compatible directory rule with its existing author and authentication settings."),
                SetupNode::Adopt,
            ));
        }
        for (name, profile) in &self.profiles.entries {
            let count = profile.routes.len();
            let status = match count {
                0 => "needs a folder".into(),
                1 => "1 folder".into(),
                _ => format!("{count} folders"),
            };
            let is_expanded = expanded.contains(name);
            let parent = nodes.len();
            let mut profile_row = Row::new(
                format!("Profile: {name} [{status}]"),
                "A profile tells Git which name, email, and account to use in its folders.",
            );
            profile_row.expanded = Some(is_expanded);
            nodes.push((profile_row, SetupNode::Profile(name.clone())));
            if is_expanded {
                let mut child = |mut row: Row, node| {
                    row.parent = Some(parent);
                    nodes.push((row, node));
                };
                child(
                    Row::new(
                        "Add or register a directory",
                        "Pick an existing project folder or enter a new path. Your repositories stay where they are.",
                    ),
                    SetupNode::AddDirectory(name.clone()),
                );
                for (root, route) in &profile.routes {
                    child(
                        Row::new(
                            root.display().to_string(),
                            format!(
                                "Author: {} <{}>. HTTPS provider accounts: {}.",
                                route.name,
                                route.email,
                                route.accounts.len()
                            ),
                        ),
                        SetupNode::Directory(name.clone(), root.clone()),
                    );
                }

                for root in profile.routes.keys() {
                    if let Some(rule) = self
                        .profiles
                        .adopted
                        .get(root)
                        .filter(|rule| !rule.in_place)
                    {
                        child(
                            Row::new(
                                format!("Take ownership of {}", rule.file.display()),
                                "Stage in-place management while preserving the original settings.",
                            ),
                            SetupNode::OwnSource(name.clone(), root.clone()),
                        );
                    }
                }
                if self.original.entries.get(name) != Some(profile)
                    || profile.routes.keys().any(|root| {
                        self.original.adopted.get(root) != self.profiles.adopted.get(root)
                    })
                {
                    child(
                        Row::new(
                            "Discard this profile's draft changes",
                            "Restore this profile's saved settings. Other draft profiles are not affected.",
                        ),
                        SetupNode::Discard(name.clone()),
                    );
                }
            }
        }

        nodes.push((
            Row::new(
                "Add profile",
                "Add a separate set of Git settings, for example for personal projects.",
            ),
            SetupNode::AddProfile,
        ));
        nodes[0].0.section = Some("Profiles and folders");
        let settings_start = nodes.len();
        if !matches!(self.reconciliation, Reconciliation::None) {
            let scope = scope_label(&self.profiles)
                .unwrap_or("Decision required. Choose how to keep your existing Git settings.");
            nodes.push((
                Row::new("Reconcile Git configuration", scope),
                SetupNode::Reconcile,
            ));
        }
        nodes.extend([
            (
                Row::new(
                    GIT_PROFILE_PRIORITY,
                    if self.profiles.prefer_profile_config {
                        "Profile settings take priority. Use global Git settings for anything the profile doesn't set."
                    } else {
                        "Choose whether Git should use a folder's profile settings before its global defaults."
                    },
                ),
                SetupNode::GitProfilePriority,
            ),
            (Row::new("Reconcile GitHub CLI configuration", self.gh_move.as_ref().map_or_else(
                || "Keep the global login, move it, or enable a separate profile login.".into(),
                |(name, _)| format!("A move to {name} is staged for review."),
            )), SetupNode::GitHubCli),
        ]);
        nodes[settings_start].0.section = Some("Git and GitHub settings");

        let finish_start = nodes.len();
        nodes.extend([
            (
                Row::new(
                    "Review changes",
                    self.review_issue().unwrap_or_else(|| "Preview directory routes, current Git scope, and every proposed file change before approving.".into()),
                ),
                SetupNode::Review,
            ),
            (Row::new("PATH help", "Find the running copy of gpm and see how to add it to your shell's PATH."), SetupNode::PathHelp),
            (Row::new("Cancel setup", "Discard this draft without writing Git configuration."), SetupNode::Cancel),
        ]);
        nodes[finish_start].0.section = Some("Review and finish");
        nodes
    }

    fn reconciliation_pending(&self) -> bool {
        self.profiles.archive.is_none() && !self.profiles.keep_original_in_place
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
                "Add a folder to {name}, or discard that empty profile."
            ));
        }

        if matches!(self.reconciliation, Reconciliation::New { .. })
            && self.reconciliation_pending()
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

fn confirm_cancel(ui: &mut Ui) -> Result<bool> {
    ui.confirm(
        "Cancel setup?",
        "All staged changes will be discarded. Git configuration will not change.",
        "Discard draft and exit setup",
    )
}

fn reconcile_gh(ui: &mut Ui, paths: &Paths, draft: &mut Draft<'_>) -> Result<()> {
    enum Choice {
        Keep,
        Move,
        Enable,
        Back,
    }

    let title = "Setup / Reconcile GitHub CLI configuration";
    let global = gh_cli::global_config(paths)?;
    let subtitle = global.as_ref().map_or_else(String::new, |path| {
        format!(
            "Detected GitHub CLI config at {} (credentials hidden).",
            path.display()
        )
    });
    let mut options = vec![(
        Row::new(
            "Keep the global GitHub CLI config as-is",
            "Profiles without a separate login use the global configuration.",
        ),
        Choice::Keep,
    )];
    if global.is_some() {
        options.push((
            Row::new(
                "Move the global GitHub CLI config to a profile",
                "All logins in the folder will move together after approval.",
            ),
            Choice::Move,
        ));
    }
    options.extend([
        (
            Row::new(
                "Use a separate GitHub CLI login for a profile",
                "Keep global settings in place and sign in separately.",
            ),
            Choice::Enable,
        ),
        (Row::new("Back", ""), Choice::Back),
    ]);
    let Some((_, choice)) = choose_node(ui, title, &subtitle, options, 0)? else {
        return Ok(());
    };
    match choice {
        Choice::Keep => draft.gh_move = None,
        Choice::Back => {}
        Choice::Move | Choice::Enable => {
            let mut profiles = vec![(Row::new("Back", ""), None)];
            profiles.extend(
                draft
                    .profiles
                    .entries
                    .iter()
                    .filter(|(_, profile)| !profile.routes.is_empty())
                    .map(|(name, _)| (Row::new(name, ""), Some(name.clone()))),
            );
            if profiles.len() == 1 {
                ui.document(title, "Add or adopt a profile directory first.", false)?;
                return Ok(());
            }
            let Some((_, Some(name))) =
                choose_node(ui, "Setup / Select a profile", "", profiles, 0)?
            else {
                return Ok(());
            };
            if matches!(choice, Choice::Move) {
                let source = global.context("The global GitHub CLI config was not found.")?;
                match ConfigMove::prepare(paths, &source, &name) {
                    Ok(movement) => {
                        ui.document(
                            "Setup / Staged GitHub CLI move",
                            &movement.summary().join("\n"),
                            false,
                        )?;
                        draft.gh_move = Some((name, movement));
                    }
                    Err(error) => {
                        ui.document(
                            "Setup / Cannot move GitHub CLI config",
                            &format!("{error:#}"),
                            false,
                        )?;
                    }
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
                ui.document(title, &format!("Staged a separate GitHub CLI config for {name} without importing the global config."), false)?;
            }
        }
    }
    Ok(())
}

fn scope_label(profiles: &Profiles) -> Option<&'static str> {
    match (&profiles.archive, profiles.keep_original_in_place) {
        (_, true) => Some("Keep original settings in place in the global Git file."),
        (Some(archive), _) if archive.work_only => {
            Some("Archive original settings and load them only under work roots.")
        }
        (Some(_), _) => Some("Archive original settings and keep them global."),
        _ => None,
    }
}

fn reconcile(ui: &mut Ui, paths: &Paths, draft: &mut Draft<'_>) -> Result<()> {
    enum Choice {
        Back,
        InPlace,
        Archive { work_only: bool },
    }
    let mut options = vec![(
        Row::new(
            "Back without changing scope",
            "Keep the current draft scope.",
        ),
        Choice::Back,
    )];
    if draft.reconciliation.can_keep_in_place() {
        options.push((
            Row::new("Keep original settings in place (recommended)", "Preserve the global file's contents and includeIf rule order. Managed routes are added after them."),
            Choice::InPlace,
        ));
    }
    if matches!(draft.reconciliation, Reconciliation::New { .. })
        && draft.profiles.adopted.is_empty()
    {
        options.push((
            Row::new(
                "Archive original settings and keep them global",
                "The original file remains included everywhere, before managed routes.",
            ),
            Choice::Archive { work_only: false },
        ));
        if draft.profiles.entries.contains_key("work") {
            options.push((
                Row::new(
                    "Archive original settings for work roots only",
                    "Outside work roots, Git will no longer load these original settings.",
                ),
                Choice::Archive { work_only: true },
            ));
        }
    }
    let Some((_, choice)) = choose_node(ui, "Setup / Reconcile Git configuration", "", options, 0)?
    else {
        return Ok(());
    };
    let work_only = match choice {
        Choice::Back => return Ok(()),
        Choice::InPlace => {
            draft.profiles.keep_original_in_place = true;
            draft.profiles.archive = None;
            return Ok(());
        }
        Choice::Archive { work_only } => work_only,
    };
    archive_original(paths, draft, work_only)
}

fn archive_original(paths: &Paths, draft: &mut Draft<'_>, work_only: bool) -> Result<()> {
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

fn adopt_profile(
    ui: &mut Ui,
    paths: &Paths,
    draft: &mut Draft<'_>,
    discovery: &Discovery,
    default_name: Option<&str>,
) -> Result<Option<String>> {
    let mut options = vec![(Row::new("Back", ""), None)];
    for (root, candidate) in &discovery.candidates {
        if draft.can_adopt(root) {
            let rule = &candidate.rule;
            options.push((
                Row::new(
                    format!("Adopt {}", path_label(paths, root)),
                    format!(
                        "Keep {} <{}> and existing sign-in settings from {}.",
                        rule.author_name,
                        rule.author_email,
                        path_label(paths, &rule.file)
                    ),
                ),
                Some((root, rule)),
            ));
        }
    }
    let Some((_, Some((root, rule)))) = choose_node(
        ui,
        "Setup / Adopt existing Git profiles",
        "Adopting registers the folder with gpm without moving it or signing you in.",
        options,
        usize::from(default_name.is_some()),
    )?
    else {
        return Ok(None);
    };
    let suggested = rule.suggested_profile(&paths.global);
    let name = if suggested.is_empty() || default_name.is_some() {
        let default = if suggested.is_empty() {
            default_name.unwrap_or("")
        } else {
            suggested
        };
        let Some(name) = ui.input(
            "Setup / Adopt profile",
            "Give this set of Git settings a short label (for example: work or personal).",
            default,
            profiles::validate_name,
        )?
        else {
            return Ok(None);
        };
        name
    } else {
        suggested.to_owned()
    };

    let mut rule = rule.clone();
    rule.in_place = match choose_node(
        ui,
        "Setup / Keep the existing profile file",
        &path_label(paths, &rule.file),
        vec![
            (
                Row::new(
                    "Manage the original file in place",
                    "Keep the original settings and let gpm add settings to this file later.",
                ),
                Some(true),
            ),
            (
                Row::new(
                    "Leave the original file untouched",
                    "gpm will use a separate config file if you change this profile later.",
                ),
                Some(false),
            ),
            (Row::new("Back", ""), None),
        ],
        usize::from(default_name.is_some()),
    )? {
        Some((_, Some(in_place))) => in_place,
        _ => return Ok(None),
    };
    draft.stage_adoption(&name, root, &rule)?;
    Ok(Some(name))
}

fn path_label(paths: &Paths, path: &Path) -> String {
    match path.strip_prefix(&paths.home) {
        Ok(relative) => format!("~/{}", relative.display()),
        Err(_) => path.display().to_string(),
    }
}

fn validate_root(paths: &Paths, profiles: &Profiles, name: &str, value: &str) -> Result<PathBuf> {
    ensure!(!value.is_empty(), "Enter a directory path.");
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

fn global_route(git: &Git) -> Result<Route> {
    Ok(Route {
        identity: None,
        name: git
            .config(None, &["--global", "--includes", "--get", "user.name"])?
            .unwrap_or_default(),
        email: git
            .config(None, &["--global", "--includes", "--get", "user.email"])?
            .unwrap_or_default(),
        accounts: BTreeMap::new(),
        settings: BTreeMap::new(),
    })
}

fn prompt_author(ui: &mut Ui, title: &str, route: &Route) -> Result<Option<(String, String)>> {
    let Some(name) = ui.input(title, "Name shown on Git commits", &route.name, |value| {
        profiles::validated_value(value, "Git author name")
    })?
    else {
        return Ok(None);
    };
    let Some(email) = ui.input(title, "Email shown on Git commits", &route.email, |value| {
        profiles::validated_value(value, "Git author email")
    })?
    else {
        return Ok(None);
    };
    Ok(Some((name, email)))
}

fn edit_route(
    ui: &mut Ui,
    git: &Git,
    profile: &str,
    root: &Path,

    routes: &BTreeMap<PathBuf, Route>,
) -> Result<Option<Route>> {
    let existing = routes.get(root);
    let mut author_ready = existing.is_some();
    let mut route = match existing {
        Some(route) => route.clone(),
        None => global_route(git)?,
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
        let Some(selected) = ui.choose("Setup / Choose a Git author identity", &labels, 0)? else {
            return Ok(None);
        };
        if selected < identities.len() {
            let chosen = identities[selected];
            route.identity = chosen.identity.clone();
            route.name = chosen.name.clone();
            route.email = chosen.email.clone();
            author_ready = true;
        } else if selected == identities.len() {
            let Some(name) = new_identity_name(ui, routes)? else {
                return Ok(None);
            };
            route.identity = Some(name);
        } else {
            return Ok(None);
        }
    }

    let before = route.clone();
    let initially_ready = author_ready;
    let mut selected = 0;
    let title = format!("Setup / {profile} / Directory");
    loop {
        let next = if author_ready {
            "Add a sign-in account if needed, then save to the draft."
        } else {
            "Set the name and email that will appear on your commits."
        };
        let subtitle = format!("{next} Folder: {}", root.display());
        let author = if author_ready {
            format!("{} <{}>", route.name, route.email)
        } else {
            "required".into()
        };
        let nodes = vec![
            (
                Row::new(
                    "Git author identity",
                    format!("Commit name and email: {author}. This does not sign you in."),
                ),
                RouteNode::Author,
            ),
            (
                Row::new(
                    "Provider accounts",
                    format!(
                        "Optional sign-in accounts for HTTPS pull and push; {} configured.",
                        route.accounts.len()
                    ),
                ),
                RouteNode::Credentials,
            ),
            (
                Row::new(
                    "Save directory to draft",
                    if author_ready {
                        "Stage this route. Review and apply from the configuration tree."
                    } else {
                        "Complete Git author identity before saving."
                    },
                ),
                RouteNode::Save,
            ),
            (
                Row::new(
                    "Back without saving",
                    "Return to the configuration tree without saving these directory edits.",
                ),
                RouteNode::Back,
            ),
        ];
        let node = if let Some((index, node)) = choose_node(ui, &title, &subtitle, nodes, selected)?
        {
            selected = index;
            node
        } else {
            RouteNode::Back
        };
        match node {
            RouteNode::Author => {
                let Some((name, email)) = prompt_author(ui, &title, &route)? else {
                    continue;
                };

                if routes.iter().any(|(other_root, other)| {
                    other_root != root
                        && other.identity == route.identity
                        && (other.name != name || other.email != email)
                }) {
                    ui.document("Setup / Shared author identity", "This author differs from the shared identity. Choose a new identity name to keep the other routes unchanged.", false)?;
                    let Some(identity) = new_identity_name(ui, routes)? else {
                        continue;
                    };
                    route.identity = Some(identity);
                }
                route.name = name;
                route.email = email;
                author_ready = true;
                selected = 2;
            }
            RouteNode::Credentials => edit_accounts(ui, &mut route.accounts)?,
            RouteNode::Save if author_ready => return Ok(Some(route)),
            RouteNode::Save => {
                ui.document(
                    "Setup / Directory is incomplete",
                    "Complete Git author identity before saving this directory.",
                    false,
                )?;
                selected = 0;
            }
            RouteNode::Back => {
                if (before == route && initially_ready == author_ready)
                    || ui.confirm(
                        "Discard directory edits?",
                        "Return to the tree without saving changes to this directory.",
                        "Discard directory edits",
                    )?
                {
                    return Ok(None);
                }
            }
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

fn new_identity_name(ui: &mut Ui, routes: &BTreeMap<PathBuf, Route>) -> Result<Option<String>> {
    ui.input(
        "Setup / New identity",
        "Identity name (config filename suffix)",
        "",
        |name| validate_identity_name(routes, name),
    )
}

fn edit_accounts(ui: &mut Ui, accounts: &mut BTreeMap<String, Account>) -> Result<()> {
    let mut selected = 0;
    loop {
        let hosts = accounts.keys().cloned().collect::<Vec<_>>();
        let mut rows = hosts
            .iter()
            .map(|host| {
                Row::new(
                    host,
                    format!(
                        "{} using {}.",
                        accounts[host].user,
                        accounts[host].method.label()
                    ),
                )
            })
            .collect::<Vec<_>>();
        rows.extend([
            Row::new(
                "Add provider account",
                "Set an HTTPS account for a Git hosting provider.",
            ),
            Row::new(
                "Back to directory",
                "Keep these edits in the directory editor.",
            ),
        ]);
        let Selection::Open(index) = ui.menu(
            "Setup / Provider accounts",
            "Optional HTTPS account selection. Never enter a password or token here.",
            &rows,
            selected,
            MenuLayout::Choices,
        )?
        else {
            return Ok(());
        };
        selected = index;
        if index == rows.len() - 1 {
            return Ok(());
        }
        let host = if index < hosts.len() {
            hosts[index].clone()
        } else {
            let Some(host) = ui.input(
                "Setup / Provider accounts",
                "Provider hostname",
                "github.com",
                |host| profiles::validate_host(&host.to_ascii_lowercase()),
            )?
            else {
                continue;
            };
            host.to_ascii_lowercase()
        };
        let method = match ui.choose(
            &format!("Setup / HTTPS credentials / {host}"),
            &[
                "Leave existing selection unchanged",
                if cfg!(target_os = "macos") {
                    "GitHub CLI / Keychain (recommended for GitHub and GHES)"
                } else {
                    "GitHub CLI / keyring (recommended for GitHub and GHES)"
                },
                "Plain Git / Git Credential Manager (provider OAuth where supported)",
                if cfg!(target_os = "macos") {
                    "Plain Git / macOS Keychain (provider token flow)"
                } else {
                    "Plain Git / macOS Keychain (macOS only)"
                },
                "Remove this managed credential route",
            ],
            0,
        )? {
            None | Some(0) => continue,
            Some(1) => Method::Gh,
            Some(2) => Method::Manager,
            Some(3) => Method::Keychain,
            Some(4) => {
                accounts.remove(&host);
                continue;
            }
            Some(_) => unreachable!("unknown provider credential method"),
        };
        let previous = accounts
            .get(&host)
            .map(|account| account.user.as_str())
            .unwrap_or_default();

        let Some(user) = ui.input(
            "Setup / Provider accounts",
            "Provider account name (login identity)",
            previous,
            |user| profiles::validated_value(user, "provider account name"),
        )?
        else {
            continue;
        };
        accounts.insert(host.clone(), Account { user, method });
        selected = accounts
            .keys()
            .position(|key| *key == host)
            .context("Draft provider account is missing")?;
    }
}

fn choose_node<T>(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    nodes: Vec<(Row, T)>,
    selected: usize,
) -> Result<Option<(usize, T)>> {
    let (rows, nodes): (Vec<_>, Vec<_>) = nodes.into_iter().unzip();

    match ui.menu(title, subtitle, &rows, selected, MenuLayout::Choices)? {
        Selection::Open(index) => Ok(Some((
            index,
            nodes
                .into_iter()
                .nth(index)
                .context("Unknown setup tree selection")?,
        ))),
        Selection::Back => Ok(None),
        Selection::Fold(_) => unreachable!("a menu without branches cannot fold"),
    }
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
    fn collapsed_profiles_hide_only_their_own_directory_rows() {
        let original = Profiles::default();
        let mut draft = Draft::new(&original, "work", Reconciliation::None);
        draft.stage_profile("personal");
        let home = Path::new("/test");
        add_route(&mut draft, "work", home);
        add_route(&mut draft, "personal", home);
        let tree = draft.tree(&Discovery::default(), &BTreeSet::from(["work".into()]));
        let work = tree
            .iter()
            .position(|(_, node)| *node == SetupNode::Profile("work".into()))
            .unwrap();
        let directory = tree
            .iter()
            .position(|(_, node)| *node == SetupNode::Directory("work".into(), home.join("work")))
            .unwrap();
        assert_eq!(tree[directory].0.parent, Some(work));
        assert!(
            tree.iter().all(
                |(_, node)| !matches!(node, SetupNode::Directory(name, _) if name == "personal")
            )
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
                .tree(&discovery, &BTreeSet::new())
                .iter()
                .any(|(_, node)| matches!(node, SetupNode::Adopt))
        );
        draft.stage_adoption(rule.suggested_profile(&paths.global), &root, rule)?;
        assert!(draft.review_issue().is_none());
        assert!(draft.changed_accounts().is_empty());
        assert!(
            !draft
                .tree(&discovery, &BTreeSet::new())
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

        assert!(store.edit(&paths, current.clone())?.is_empty());
        let mut draft = Draft::new(&current, "work", Reconciliation::None);
        let expanded = BTreeSet::from(["work".into()]);
        let nodes = draft.tree(&discovery, &expanded);
        assert!(
            nodes
                .iter()
                .any(|(_, node)| *node == SetupNode::OwnSource("work".into(), root.clone()))
        );
        draft.profiles.adopted.get_mut(&root).unwrap().in_place = true;
        let nodes = draft.tree(&discovery, &expanded);
        assert!(
            nodes
                .iter()
                .any(|(_, node)| *node == SetupNode::Discard("work".into()))
        );
        draft.discard("work");
        assert_eq!(draft.profiles, current);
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
