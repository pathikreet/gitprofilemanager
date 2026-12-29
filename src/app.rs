use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::Path,
};

use anyhow::{Context, Result, ensure};

use crate::{
    Operation, auth,
    common::{
        git::Git,
        paths::Paths,
        process,
        terminal::{self, Tone},
    },
    gh_cli,
    profiles::{self, Method, Profiles, Route},
    repositories, setup,
    state::{Drift, Plan, Store},
    ui::{MenuLayout, Row, Selection, Ui},
};

pub fn run(
    paths: &Paths,
    operation: Operation,
    plain: bool,
    findings: &[String],
    allow_insecure_gh_token_file: bool,
) -> Result<()> {
    Ui::run(plain, findings, |ui| {
        run_command(ui, paths, operation, plain, allow_insecure_gh_token_file)
    })
}

fn run_command(
    ui: &mut Ui,
    paths: &Paths,
    operation: Operation,
    plain: bool,
    allow_insecure_gh_token_file: bool,
) -> Result<()> {
    let store = Store::load(paths)?;
    let review = match &operation {
        Operation::Setup { preview, .. }
        | Operation::Remove { preview, .. }
        | Operation::Rollback { preview, .. }
        | Operation::Nuke { preview }
        | Operation::Uninstall { preview } => Some(*preview),
        Operation::Clone { .. } => Some(false),
        _ => None,
    };
    if let Some(preview) = review
        && store.current()?.first_changed_path()?.is_some()
    {
        let mut lines = vec!["Review external Git changes before continuing this command.".into()];

        if matches!(operation, Operation::Setup { .. }) {
            lines.extend(gh_reconciliation_lines(paths)?);
        }

        if matches!(
            operation,
            Operation::Rollback {
                revision: None,
                initial: false,
                ..
            }
        ) {
            lines.push("Approval adds a revision. Use `gpm history` to choose which revision to restore afterward.".into());
        }
        return reconcile(ui, paths, &Git::find()?, store, preview, lines);
    }
    match operation {
        Operation::Setup {
            migrate: true,
            preview,
            ..
        } => migrate(ui, paths, store, preview),
        Operation::Setup {
            profile, preview, ..
        } => setup(ui, paths, store, &profile, preview, allow_insecure_gh_token_file),

        Operation::List => list(ui, paths, &store, plain),

        Operation::Check {
            repository,
            network,
        } => check(ui, paths, &store, &repository, network, allow_insecure_gh_token_file),
        Operation::Remove { profile, preview } => remove(ui, paths, store, &profile, preview),
        Operation::Uninstall { preview } => crate::uninstall::run(ui, paths, &store, preview),
        Operation::MigrateInstall { preview } => {
            crate::install_path::migrate(ui, paths, store, preview)
        }

        Operation::Rollback {
            revision,
            initial,
            preview,
        } => rollback(ui, paths, store, revision, initial, preview),
        Operation::Nuke { preview } => rollback(ui, paths, store, None, true, preview),

        Operation::History => history(ui, paths, store, plain),
        Operation::Recover { preview } => recover(ui, paths, store, preview),
        Operation::Clone { url, destination } => clone(ui, paths, &store, &url, &destination),
        Operation::SetupShell => {
            unreachable!("Shell setup script is dispatched before state resolution")
        }

        Operation::State | Operation::AddToPath { .. } => {
            unreachable!("Install choices are dispatched before state resolution")
        }
        Operation::CredentialHelper { .. } => {
            unreachable!("Credential helper is dispatched before state resolution")
        }
    }
}

fn rollback(
    ui: &mut Ui,
    paths: &Paths,
    store: Store,
    revision: Option<u64>,
    initial: bool,
    preview: bool,
) -> Result<()> {
    if let Some(plan) = review_rollback(ui, paths, &store, revision, initial, preview)? {
        commit(ui, paths, store, plan)?;
    }
    Ok(())
}

fn review_rollback(
    ui: &mut Ui,
    paths: &Paths,
    store: &Store,
    revision: Option<u64>,
    initial: bool,
    preview: bool,
) -> Result<Option<Plan>> {
    let plan = store.rollback(paths, revision, initial)?;
    if !ui.is_fullscreen() {
        let (title, question) = if initial {
            (
                "Restore / Original Git configuration",
                "Restore the original Git configuration?",
            )
        } else {
            ("Rollback / Review revision", "Restore this configuration?")
        };
        let approved = review_plan(
            ui,
            &plan,
            title,
            preview,
            Vec::new(),
            question,
            "Restore configuration",
        )?;
        return Ok(approved.then_some(plan));
    }

    let current = store
        .revisions()
        .next_back()
        .context("Missing current revision for rollback review.")?;
    let target = store.rollback_target(revision, initial)?;
    let target_name = target.map_or_else(
        || "the original Git configuration".into(),
        |saved| format!("revision {}", saved.id),
    );
    let selection = vec![
        format!("Current: revision {}", current.id),
        format!("Restore to: {target_name}"),
    ];
    if plan.is_empty() {
        ui.sectioned_report(
            "Rollback / Nothing to change",
            &[
                ("Selected configuration", selection),
                (
                    "No changes needed",
                    vec!["The selected settings are already in effect.".into()],
                ),
            ],
            &[],
        )?;
        return Ok(None);
    }

    let profiles = target.map_or_else(
        || vec!["No managed profiles will remain. Original Git settings are restored.".into()],
        |saved| saved_profile_details(&saved.profiles),
    );
    let sections = [
        (
            if preview {
                "Preview only"
            } else {
                "Step 1 of 2: Review"
            },
            selection,
        ),
        ("Profiles after rollback", profiles),
        ("What will change", plan.summary()),
        (
            "What stays untouched",
            vec![
                "Repositories and saved sign-ins are not removed.".into(),
                "The restore saves a new revision instead of overwriting a previous one.".into(),
            ],
        ),
    ];
    if preview {
        ui.sectioned_report("Rollback / Preview", &sections, &[])?;
        return Ok(None);
    }
    if !ui.review_sections("Rollback / Review changes", &sections)? {
        return Ok(None);
    }

    let rows = [
        Row::new(
            "Cancel rollback",
            "Leave Git settings and saved history unchanged.",
        ),
        Row::new(
            "Restore configuration",
            format!("Apply the reviewed changes to restore {target_name} as a new revision."),
        ),
    ];
    let approved = ui.menu(
        "Rollback / Approve restore",
        &format!("Step 2 of 2: Restore {target_name}? Nothing has changed yet."),
        &rows,
        0,
        MenuLayout::Choices,
    )? == Selection::Open(1);
    Ok(approved.then_some(plan))
}

fn saved_profile_details(profiles: &Profiles) -> Vec<String> {
    let names = profiles
        .entries
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    vec![
        format!(
            "Profiles ({}): {}",
            names.len(),
            if names.is_empty() {
                "none".into()
            } else {
                names.join(", ")
            },
        ),
        format!("Folders: {}", profiles.routes().count()),
    ]
}

struct HistoryEntry {
    revision: Option<u64>,
    title: String,
    details: Vec<String>,
}

fn history(ui: &mut Ui, paths: &Paths, store: Store, plain: bool) -> Result<()> {
    const TITLE: &str = "History / Saved revisions";
    const BASELINE: &str = "Original Git configuration (protected baseline)";
    const BASELINE_DETAILS: &str = "Git settings from before gpm started managing your profiles.";

    let current = store.current()?;
    let warnings = current
        .first_changed_path()?
        .into_iter()
        .map(history_warning)
        .collect::<Vec<_>>();
    if !plain && !ui.is_fullscreen() {
        let mut lines = vec!["initial (protected baseline)".into()];
        lines.extend(store.revisions().map(|revision| {
            format!(
                "{}: {} profiles",
                revision.id,
                revision.profiles.entries.len()
            )
        }));
        return ui.report(TITLE, &lines, &warnings);
    }

    let mut entries: Vec<_> = store
        .revisions()
        .rev()
        .map(|revision| {
            let id = revision.id;
            let is_current = id == current.id;

            HistoryEntry {
                revision: Some(id),
                title: if is_current {
                    format!("Revision {id} (current)")
                } else {
                    format!("Revision {id}")
                },
                details: saved_profile_details(&revision.profiles),
            }
        })
        .collect();
    if entries.is_empty() {
        return ui.sectioned_report(
            TITLE,
            &[
                (
                    "No saved revisions",
                    vec![
                        "Run `gpm setup` to create a profile. There is nothing to restore yet."
                            .into(),
                    ],
                ),
                (BASELINE, vec![BASELINE_DETAILS.into()]),
            ],
            &warnings,
        );
    }
    entries.push(HistoryEntry {
        revision: None,
        title: BASELINE.into(),
        details: vec![BASELINE_DETAILS.into()],
    });

    if plain {
        let labels = entries
            .iter()
            .map(|entry| entry.title.clone())
            .collect::<Vec<_>>();
        if !ui.is_interactive() {
            return ui.report(TITLE, &labels, &warnings);
        }
        ui.report(TITLE, &[], &warnings)?;
        let Some(index) = ui.choose(TITLE, &labels, 0)? else {
            return Ok(());
        };
        let mut entry = entries.swap_remove(index);
        entry.details.push(match entry.revision {
            Some(id) if id == current.id => {
                "This revision is already current. No rollback is needed.".into()
            }
            Some(id) => format!("Rollback: gpm rollback {id}"),
            None => "Rollback: gpm rollback --initial".into(),
        });
        return ui.sectioned_report(TITLE, &[(entry.title, entry.details)], &[]);
    }

    let rows = entries
        .iter()
        .map(|entry| Row::new(&entry.title, entry.details.join("\n")))
        .collect::<Vec<_>>();
    let subtitle = if warnings.is_empty() {
        "Newest first. Choose an older revision to review restoring its saved settings."
    } else {
        "Git settings changed outside gpm. Review those changes before restoring."
    };
    let mut selected = 0;
    loop {
        let Selection::Open(index) =
            ui.menu(TITLE, subtitle, &rows, selected, MenuLayout::History)?
        else {
            return Ok(());
        };
        selected = index;
        let entry = &entries[index];
        if entry.revision == Some(current.id) {
            ui.report(
                &format!("History / {}", entry.title),
                &entry.details,
                &warnings,
            )?;
        } else if let Some(path) = current.first_changed_path()? {
            ui.report(
                "History / Restore unavailable",
                &[
                    "Reconcile external Git changes in `gpm setup` before restoring a revision."
                        .into(),
                ],
                &[history_warning(path)],
            )?;
        } else if let Some(plan) = review_rollback(
            ui,
            paths,
            &store,
            entry.revision,
            entry.revision.is_none(),
            false,
        )? {
            return commit(ui, paths, store, plan);
        }
    }
}

fn history_warning(path: &Path) -> String {
    format!(
        "Warning: {} differs from the history below. Run `gpm setup --preview` to review scope choices.",
        path.display()
    )
}

fn setup(
    ui: &mut Ui,
    paths: &Paths,
    store: Store,
    name: &str,
    preview: bool,
    allow_insecure_gh_token_file: bool,
) -> Result<()> {
    profiles::validate_name(name)?;
    let current = store.current()?;
    let git = Git::find()?;
    let reconciliation = setup::Reconciliation::inspect(paths, &git, &store, &current.profiles)?;
    let user_config = current.profiles.user_config(store.original()?);
    let discovery = crate::adopt::discover(paths, &git, &user_config, &current.profiles)?;
    if preview {
        let mut lines = inspection_lines(paths, &git)?;
        lines.extend(profile_lines(&current.profiles));
        lines.extend(gh_reconciliation_lines(paths)?);
        lines.push(if current.profiles.prefer_profile_config {
            "Git profile priority: profile settings take priority and global settings remain a fallback. Apply setup to update older layouts.".into()
        } else {
            "Setup can prioritise profile settings in their folders while keeping global settings as a fallback.".into()
        });
        if reconciliation.can_keep_in_place() {
            lines.push("Detected existing directory-based includeIf rules. Setup can keep them in the global Git config.".into());
        }
        if !discovery.candidates.is_empty() {
            lines.push(format!(
                "Existing directory profiles available to adopt: {}. Setup can reuse their author and authentication settings.",
                discovery.candidates.len()
            ));
        }
        return ui.report("Setup / Preview", &lines, &discovery.notices);
    }

    for notice in &discovery.notices {
        eprintln!("{}", Tone::Warning.stderr(notice));
    }
    terminal::require()?;

    let Some(plan) = setup::wizard(
        ui,
        paths,
        &git,
        &store,
        &current.profiles,
        setup::Options {
            initial: name,
            reconciliation,
            allow_insecure_gh_token_file,
        },
        &discovery,
    )?
    else {
        return Ok(());
    };
    if !plan.is_empty() {
        commit(ui, paths, store, plan)?;
    }
    if Store::load(paths)?
        .current()?
        .profiles
        .entries
        .values()
        .any(|profile| profile.gh_isolated)
    {
        gh_cli::enable_in_shell(ui, paths).context(
            "Profiles are saved, but configuring the shell startup file did not complete",
        )?;
    }
    Ok(())
}

fn gh_reconciliation_lines(paths: &Paths) -> Result<Vec<String>> {
    Ok(gh_cli::global_config(paths)?.map_or_else(Vec::new, |path| vec![
        format!("Detected global GitHub CLI configuration at {} (credentials hidden).", path.display()),
        "Setup can keep GitHub CLI as-is, use a separate login, or move its config to a profile.".into(),
    ]))
}

fn migrate(ui: &mut Ui, paths: &Paths, store: Store, preview: bool) -> Result<()> {
    let current = store.current()?;
    let mut profiles = current.profiles;
    ensure!(
        !profiles.entries.is_empty(),
        "There are no saved profiles to migrate. Use the original state directory, or run setup to configure profiles."
    );
    store.verify()?;
    profiles.share_accounts(&paths.global)?;
    let plan = store.edit(paths, profiles.clone())?;
    if plan.is_empty() {
        return ui.report(
            "Migration / Up to date",
            &[
                "No migration is needed; saved profiles already use the current config format."
                    .into(),
            ],
            &[],
        );
    }

    let mut lines = vec!["Migrate saved profile configuration:".into()];
    lines.extend(profile_lines(&profiles));
    lines.push("Original snapshots and retained revisions will be kept for rollback.".into());
    if review_plan(
        ui,
        &plan,
        "Migration / Saved profiles",
        preview,
        lines,
        "Apply this migration for all saved profiles?",
        "Apply migration",
    )? {
        commit(ui, paths, store, plan)?;
    } else if !preview {
        ui.suspend()?;

        println!(
            "{}",
            Tone::Warning.stdout("Migration canceled; Git configuration was not changed.")
        );
    }
    Ok(())
}

fn reconcile(
    ui: &mut Ui,
    paths: &Paths,
    git: &Git,
    store: Store,
    preview: bool,
    mut lines: Vec<String>,
) -> Result<()> {
    let Some(review) = store
        .reconcile(paths, git)
        .context("Left the changes as-is. Until you resolve the change below, gpm will not write Git settings or clone with a profile")?
    else {
        lines.push("No external changes remain. Run your original command again to continue.".into());
        return ui.report("Reconcile / No external changes", &lines, &[]);
    };
    if !preview {
        terminal::require()
            .context("Run `gpm setup --preview` to see scope choices without editing")?;
    }
    lines.push("Reconcile changes made outside gpm (values hidden):".into());
    for (name, root) in &review.adopted {
        lines.push(format!(
            "  Adopt {name} at {} as-is. Its include stays tied to that directory.",
            root.display()
        ));
    }
    let mut moves = BTreeMap::new();
    for (index, edit) in review.edits.iter().enumerate() {
        let keys = edit
            .keys()
            .iter()
            .map(|key| crate::reconcile::setting_label(key))
            .collect::<Vec<_>>()
            .join(", ");
        let (label, pitfall) = match edit {
            Drift::Settings { profile, edits } => {
                let pitfall = if profile.is_some() {
                    "Only this profile gets the change; its directory settings can still override it."
                } else if edits.iter().any(|edit| edit.key.starts_with("credential.")) {
                    "Other repos may use this helper and sign in with the wrong account. Managed accounts can override it."
                } else {
                    "This can affect repos outside your profiles. Profile or repo settings can override it."
                };
                (keys, pitfall)
            }
            Drift::Routes { file, .. } => (
                if keys.is_empty() {
                    format!("Formatting changes in {}", file.display())
                } else {
                    format!("{keys} in {}", file.display())
                },
                "Only directories using this config get the change; shared directories get it too.",
            ),
        };
        let scope = edit.source().unwrap_or("global");
        lines.push(format!("  {label} [{scope}]"));
        lines.push(format!("    Keep as-is: {pitfall}"));
        let targets = review.destinations(edit).collect::<Vec<_>>();
        if targets.is_empty() {
            let reason = match edit {
                Drift::Settings { edits, .. }
                    if edits.iter().any(|edit| edit.values.is_empty()) =>
                {
                    "This edit removed a setting; there is no value to move."
                }
                _ if !edit.can_move() => "This change cannot safely be moved.",
                _ => "No other managed profile is available.",
            };
            lines.push(format!("    {reason}"));
            continue;
        }
        if preview {
            lines.push(format!(
                "    Or move to: {} (may replace settings there).",
                targets.join(", ")
            ));
        } else {
            let mut rows = vec![Row::new(format!("Keep as-is ({scope})"), pitfall)];
            rows.extend(
                targets
                    .iter()
                    .map(|name| Row::new(format!("Move to profile {name}"), "The change will no longer apply from its current source and may replace settings in the target.")),
            );
            let Selection::Open(choice) = ui.menu(
                "Reconcile / Where should this change apply?",
                &format!("{label} [{scope}]"),
                &rows,
                0,
                MenuLayout::Choices,
            )?
            else {
                ui.suspend()?;

                println!("{}", Tone::Warning.stdout("Left the changes untouched. gpm will ask again before changing Git settings or cloning."));
                return Ok(());
            };
            if let Some(index_in_targets) = choice.checked_sub(1) {
                let target = targets[index_in_targets];
                moves.insert(index, target.to_owned());
                lines.push(format!(
                    "    Move to {target}. The change will no longer apply from its current source."
                ));
            }
        }
    }
    let plan = store.plan_reconciliation(paths, git, &review, &moves)?;
    lines.push("The protected original and prior revisions remain available for rollback.".into());

    if review_plan(
        ui,
        &plan,
        "Reconcile / Review external changes",
        preview,
        lines,
        "Apply this reconciliation as a new revision?",
        "Apply reconciliation",
    )? {
        commit(ui, paths, store, plan)?;

        println!(
            "{} Only reconciliation was applied.",
            Tone::Heading.stdout("Run your original command again to continue.")
        );
    } else if !preview {
        ui.suspend()?;
        println!("{}", Tone::Warning.stdout("Left the changes untouched. gpm will ask again before changing Git settings or cloning."));
    }
    Ok(())
}

fn inspection_lines(paths: &Paths, git: &Git) -> Result<Vec<String>> {
    let output = process::checked(
        git.command(None).args([
            "config",
            "--list",
            "--show-origin",
            "--show-scope",
            "--name-only",
            "-z",
        ]),
        "inspect Git configuration origins",
    )?;

    let fields: Vec<_> = output
        .stdout
        .strip_suffix(&[0])
        .unwrap_or(&output.stdout)
        .split(|byte| *byte == 0)
        .filter(|_| !output.stdout.is_empty())
        .collect();
    let (records, remainder) = fields.as_chunks::<3>();
    ensure!(remainder.is_empty(), "Unexpected Git config origin output.");
    let mut scopes = std::collections::BTreeSet::new();
    let mut helpers = 0;
    let mut includes = 0;
    for [scope, _, name] in records {
        let scope = String::from_utf8_lossy(scope);
        if ["system", "global", "local", "worktree", "command"].contains(&scope.as_ref()) {
            scopes.insert(scope.into_owned());
        }
        helpers += usize::from(name.starts_with(b"credential.") && name.ends_with(b".helper"));
        includes += usize::from(name.starts_with(b"include.") || name.starts_with(b"includeif."));
    }
    let mut lines = vec![
        format!("Global routing entry point: {}", paths.global.display()),
        format!(
            "Git config scopes: {}",
            scopes.into_iter().collect::<Vec<_>>().join(", ")
        ),
        format!(
            "Detected {includes} include and {helpers} credential helper entries (values hidden)."
        ),
    ];
    for variable in [
        "GIT_CONFIG_GLOBAL",
        "XDG_CONFIG_HOME",
        "GH_CONFIG_DIR",
        "GIT_CONFIG_COUNT",
    ] {
        if env::var_os(variable).is_some() {
            lines.push(format!(
                "Configuration environment override set: {variable}"
            ));
        }
    }
    Ok(lines)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListNode<'a> {
    Drift,
    Profile(&'a str),
    Folder(&'a str, &'a Path),
}

const LIST_CHECK_HINT: &str =
    "Run `gpm check` in a checkout to see the settings Git and GitHub CLI actually use.";

fn list(ui: &mut Ui, paths: &Paths, store: &Store, plain: bool) -> Result<()> {
    const TITLE: &str = "List / Managed profiles";

    let current = store.current()?;
    let profiles = &current.profiles;
    let warnings = current.first_changed_path()?.into_iter().map(|path| format!(
        "[Drift Detected] Warning: {} differs from saved state. Run `gpm setup --preview` to see what can stay as-is or move to a profile.",
        path.display()
    )).collect::<Vec<_>>();
    if !plain && !ui.is_fullscreen() {
        return ui.report(TITLE, &profile_lines(profiles), &warnings);
    }

    let Some(first) = profiles.entries.keys().next().map(String::as_str) else {
        return ui.sectioned_report(
            TITLE,
            &[(
                "No managed profiles",
                vec![
                    "Run `gpm setup` to create a profile and add a folder.".into(),
                    "Run `gpm setup --preview` to inspect existing Git settings without making changes.".into(),
                ],
            )],
            &warnings,
        );
    };

    if plain {
        return list_plain(ui, TITLE, profiles, &warnings);
    }

    let summary = format!(
        "Saved settings (read-only) | Profiles: {} | Folders: {}\nOpen a folder for its commit identity and accounts.",
        profiles.entries.len(),
        profiles.routes().count(),
    );
    let mut expanded = BTreeSet::from([first]);
    let mut selected = if warnings.is_empty() {
        ListNode::Profile(first)
    } else {
        ListNode::Drift
    };

    loop {
        let mut entries = Vec::new();
        if !warnings.is_empty() {
            entries.push((
                Row::new(
                    "[Drift Detected] Configuration changed",
                    "The saved settings shown here may not match Git. Open this warning for the changed path and next steps.",
                ),
                ListNode::Drift,
            ));
        }
        for (name, profile) in &profiles.entries {
            let count = profile.routes.len();

            let mut row = Row::new(
                format!(
                    "{name} [{count} {}]",
                    if count == 1 { "folder" } else { "folders" }
                ),
                "Open a folder to see its saved Git author and sign-in settings.",
            );
            row.expanded = Some(expanded.contains(name.as_str()));
            let parent = entries.len();
            entries.push((row, ListNode::Profile(name)));
            if expanded.contains(name.as_str()) {
                for (root, route) in &profile.routes {
                    let label = match root.strip_prefix(&paths.home) {
                        Ok(relative) if relative.as_os_str().is_empty() => "~".into(),
                        Ok(relative) => format!("~/{}", relative.display()),
                        Err(_) => root.display().to_string(),
                    };
                    let mut row = Row::new(
                        label,
                        format!(
                            "Commit author: {} <{}>\nConfigured HTTPS accounts: {}",
                            route.name,
                            route.email,
                            route.accounts.len(),
                        ),
                    );
                    row.parent = Some(parent);
                    entries.push((row, ListNode::Folder(name, root)));
                }
            }
        }

        let (rows, nodes): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        let index = nodes.iter().position(|node| *node == selected).unwrap_or(0);
        match ui.menu(TITLE, &summary, &rows, index, MenuLayout::ProfileTree)? {
            Selection::Back => return Ok(()),
            Selection::Fold(index) => {
                selected = nodes[index];
                if let ListNode::Profile(name) = selected {
                    expanded.remove(name);
                }
            }
            Selection::Open(index) => {
                selected = nodes[index];
                match selected {
                    ListNode::Drift => ui.report("List / Configuration warning", &[], &warnings)?,
                    ListNode::Profile(name) => {
                        expanded.insert(name);
                    }
                    ListNode::Folder(name, root) => {
                        list_folder(ui, profiles, name, root, &warnings)?;
                    }
                }
            }
        }
    }
}

fn list_plain(ui: &mut Ui, title: &str, profiles: &Profiles, warnings: &[String]) -> Result<()> {
    fn count_label(count: usize, singular: &str, plural: &str) -> String {
        format!("{count} {}", if count == 1 { singular } else { plural })
    }

    let profile_count = count_label(profiles.entries.len(), "profile", "profiles");
    let folder_count = count_label(profiles.routes().count(), "folder", "folders");
    let mut sections = vec![(
        "Saved settings (read-only)".into(),
        vec![format!("{profile_count}, {folder_count}")],
    )];
    for (name, profile) in &profiles.entries {
        let folders = count_label(profile.routes.len(), "folder", "folders");

        let mut lines = vec![format!(
            "GitHub CLI (gh): {}",
            list_gh_mode(profile.gh_isolated)
        )];
        if let Some(branch) = &profile.default_branch {
            lines.push(format!("Default branch for new repositories: {branch}"));
        }
        for (root, route) in &profile.routes {
            lines.push(format!("Folder: {}", root.display()));

            let (author, identity) = list_author(route);
            lines.push(format!("  Commit author: {author}"));
            lines.extend(identity.map(|line| format!("  {line}")));
            lines.extend(list_adopted_config(profiles, root).map(|line| format!("  {line}")));
            if route.accounts.is_empty() {
                lines.push("  Git HTTPS accounts: none saved for this folder".into());
            } else {
                lines.push("  Configured Git HTTPS accounts:".into());
                lines.extend(account_lines(route).map(|account| format!("    {account}")));
            }
        }
        sections.push((format!("Profile: {name} ({folders})"), lines));
    }
    sections.push(("What's active?".into(), vec![LIST_CHECK_HINT.into()]));
    ui.sectioned_report(title, &sections, warnings)
}

fn list_author(route: &Route) -> (String, Option<String>) {
    let identity = route
        .identity
        .as_ref()
        .map(|identity| format!("Named identity: {identity}"));
    (format!("{} <{}>", route.name, route.email), identity)
}

fn list_adopted_config(profiles: &Profiles, root: &Path) -> Option<String> {
    profiles.adopted.get(root).map(|rule| {
        let mode = if rule.in_place {
            "Existing config managed in place"
        } else {
            "Existing config kept unchanged"
        };
        format!("{mode}: {}", rule.file.display())
    })
}

fn list_gh_mode(isolated: bool) -> &'static str {
    if isolated {
        "A separate login configuration is enabled for this profile."
    } else {
        "No separate login configuration is enabled for this profile."
    }
}

fn list_folder(
    ui: &mut Ui,
    profiles: &Profiles,
    name: &str,
    root: &Path,
    warnings: &[String],
) -> Result<()> {
    let profile = &profiles.entries[name];
    let route = &profile.routes[root];

    let (author, identity) = list_author(route);
    let author = std::iter::once(author).chain(identity).collect();
    let mut git = Vec::new();
    if let Some(branch) = &profile.default_branch {
        git.push(format!("Profile default for new repositories: {branch}"));
    }
    git.extend(list_adopted_config(profiles, root));

    let mut https = account_lines(route).collect::<Vec<_>>();
    if https.is_empty() {
        https.push(
            "No accounts saved for this folder. Git may use inherited or existing settings.".into(),
        );
    }

    let gh = list_gh_mode(profile.gh_isolated);
    ui.sectioned_report(
        &format!("List / {name} / Folder settings"),
        &[
            ("Folder", vec![root.display().to_string()]),
            ("Git author identity", author),
            ("Git configuration", git),
            ("Configured Git HTTPS accounts", https),
            ("GitHub CLI (gh)", vec![gh.into()]),
            ("What's active?", vec![LIST_CHECK_HINT.into()]),
        ],
        warnings,
    )
}

fn account_lines(route: &Route) -> impl Iterator<Item = String> + '_ {
    route
        .accounts
        .iter()
        .map(|(host, account)| format!("{host}: {} ({})", account.user, account.method.label()))
}

fn profile_lines(profiles: &Profiles) -> Vec<String> {
    let mut lines = Vec::new();
    if profiles.entries.is_empty() {
        lines.push("No managed profiles.".into());
    }
    for (profile, root, route) in profiles.routes() {
        lines.push(format!("{profile}  {}", root.display()));
        lines.push(format!("  author: {} <{}>", route.name, route.email));

        if let Some(branch) = &profiles.entries[profile].default_branch {
            lines.push(format!("  initial branch: {branch}"));
        }

        if let Some(rule) = profiles.adopted.get(root) {
            let mode = if rule.in_place {
                "managed in place"
            } else {
                "borrowed Git settings"
            };
            lines.push(format!("  {mode}: {}", rule.file.display()));
        }
        lines.extend(account_lines(route).map(|account| format!("  {account}")));
    }
    lines
}

fn review_plan(
    ui: &mut Ui,
    plan: &Plan,
    title: &str,
    preview: bool,
    mut lines: Vec<String>,
    question: &str,
    action: &str,
) -> Result<bool> {
    lines.extend(plan.summary());
    if preview || plan.is_empty() {
        if !preview {
            lines.push("No configuration changes are needed.".into());
        }
        ui.report(title, &lines, &[])?;
        return Ok(false);
    }
    ui.review(title, &lines, question, action)
}

fn recover(ui: &mut Ui, paths: &Paths, store: Store, preview: bool) -> Result<()> {
    let mut lines = store
        .recovery()?
        .iter()
        .map(|(path, change)| {
            format!(
                "  {} {}",
                change.after.operation(&change.before),
                path.display()
            )
        })
        .collect::<Vec<_>>();

    if let Some(movement) = store.recovery_gh_move() {
        lines.extend(movement.summary());
    } else if lines.is_empty() && ui.is_fullscreen() {
        lines.push(
            "No Git files need to change. Recovery will finish saving the approved revision."
                .into(),
        );
    }
    if preview {
        return ui.report("Recover / Pending changes", &lines, &[]);
    }
    if ui.review(
        "Recover / Pending changes",
        &lines,
        "Finish this previously approved transaction?",
        "Finish transaction",
    )? {
        ui.suspend()?;
        store.recover()?;
        Store::load(paths)?.verify()?;

        println!("{}", Tone::Success.stdout("Transaction recovered."));
    }
    Ok(())
}

fn commit(ui: &mut Ui, paths: &Paths, store: Store, plan: Plan) -> Result<()> {
    ui.suspend()?;
    store.commit(plan)?;
    Store::load(paths)?.verify()?;
    Git::find()?.config(Some(&paths.home), &["--includes", "--list", "--name-only"])?;

    println!(
        "{} Use `check <repository>` to verify effective Git settings.",
        Tone::Success.stdout("Configuration applied.")
    );
    Ok(())
}

fn check(
    ui: &mut Ui,
    paths: &Paths,
    store: &Store,
    repository: &Path,
    network: bool,
    allow_insecure_gh_token_file: bool,
) -> Result<()> {
    let revision = store.current()?;
    let changed = revision.first_changed_path()?;
    let mut warnings = Vec::new();
    if let Some(path) = &changed {
        warnings.push(format!(
            "Warning: managed config differs from the saved revision at {}. \
             Profile labels come from saved state; Git settings below come from the live config. \
             Run `gpm setup --preview` to review scope choices.",
            path.display()
        ));
        if network {
            warnings.push(
                "Skipping the network check until the configuration difference is resolved.".into(),
            );
        }
    }
    let repository = paths.user_path(repository)?;
    let git = Git::find()?;
    let gitdir = git.repository(&repository).with_context(|| {
        format!(
            "Cannot inspect {}. Pass a Git repository path or run `gpm check` from inside a repository; \
             a profile root containing repositories is not itself a repository.",
            repository.display()
        )
    })?;

    let mut sections = [
        ("Profile", Vec::new()),
        ("Git author identity", Vec::new()),
        ("Git HTTPS credentials (origin)", Vec::new()),
        ("GitHub CLI (gh)", Vec::new()),
        ("Network verification", Vec::new()),
    ];
    let result = check_repository(
        paths,
        &git,
        &repository,
        &gitdir,
        &revision.profiles,
        network && changed.is_none(),
        allow_insecure_gh_token_file,
        &mut sections,
    );
    if !warnings.is_empty() || sections.iter().any(|(_, lines)| !lines.is_empty()) {
        let name = repository.file_name().unwrap_or(repository.as_os_str());
        ui.sectioned_report(
            &format!("Check / {}", name.to_string_lossy()),
            &sections,
            &warnings,
        )?;
    }
    result?;
    ensure!(
        changed.is_none(),
        "Live Git configuration did not verify against the saved revision. Run `gpm setup --preview` to review reconciliation."
    );
    Ok(())
}

fn check_repository(
    paths: &Paths,
    git: &Git,
    repository: &Path,
    gitdir: &Path,
    profiles: &Profiles,
    network: bool,
    allow_insecure_gh_token_file: bool,
    sections: &mut [(&str, Vec<String>); 5],
) -> Result<()> {
    let [
        (_, profile),
        (_, author),
        (_, https),
        (_, gh),
        (_, verification),
    ] = sections;
    let routes = profiles.matching_routes(gitdir);
    profile.push(match routes.last() {
        Some((name, root, _)) => format!("{name} ({})", root.display()),
        None => "Unmanaged".into(),
    });
    let name = git.config(Some(repository), &["--show-origin", "--get", "user.name"])?;
    let email = git.config(Some(repository), &["--show-origin", "--get", "user.email"])?;
    let sources =
        [&name, &email].map(|entry| entry.as_deref().and_then(|value| value.split_once('\t')));
    let shared_source = match sources {
        [Some((first, _)), Some((second, _))] if first == second => Some(first),
        _ => None,
    };
    if let Some(source) = shared_source {
        author.push(format!("Git config: {source}"));
    }
    for (key, entry, source) in [
        ("user.name", name.as_deref(), sources[0]),
        ("user.email", email.as_deref(), sources[1]),
    ] {
        author.push(match (entry, source, shared_source) {
            (_, Some((_, value)), Some(_)) => format!("  {key}: {value}"),
            (_, Some((origin, value)), None) => format!("{key}: {value} ({origin})"),
            (Some(value), None, _) => format!("{key}: {value}"),
            (None, None, _) => format!("{key}: not set"),
        });
    }

    let Some(url) = git.origin(repository)? else {
        https.push("No origin remote; no HTTPS route to inspect.".into());
        ensure!(!network, "The repository has no origin remote.");
        return Ok(());
    };
    let host = match profiles::https_host(&url) {
        Ok(host) => host,
        Err(error) => {
            https.push(
                "Origin is not a supported HTTPS URL; no managed HTTPS route was inspected.".into(),
            );
            if network {
                return Err(error).context("Cannot verify remote access");
            }
            return Ok(());
        }
    };

    match gh_cli::checkout_status(paths, profiles, repository, host) {
        Ok(status) => *gh = status,
        Err(error) => gh.push(format!("Could not inspect the GitHub CLI account: {error}")),
    }
    https.push(format!("Host: {host}"));
    let selected = routes
        .iter()
        .rev()
        .find_map(|(name, _, route)| route.accounts.get(host).map(|account| (*name, account)));
    let account = selected.map(|(_, account)| account);
    if let Some(account) = account {
        https.push(format!(
            "Managed login: {} ({})",
            account.user,
            account.method.label()
        ));
    } else if routes
        .iter()
        .any(|(_, root, _)| profiles.adopted.contains_key(*root))
    {
        https.push(
            "Existing Git settings (kept by adoption; no GPM account enrolled for this host)."
                .into(),
        );
    } else {
        https.push("No GPM account enrolled for this host.".into());
    }

    let username = git.config(
        Some(repository),
        &["--get-urlmatch", "credential.username", &url],
    )?;
    let helper = git.config(
        Some(repository),
        &["--get-urlmatch", "credential.helper", &url],
    )?;
    if let Some(effective) = username {
        if account.is_some_and(|account| !account.user.eq_ignore_ascii_case(&effective)) {
            https.push(
                "Warning: the effective credential username differs from the managed account."
                    .into(),
            );
        }
        https.push("Matching credential username is set (value hidden).".into());
    }
    https.push(format!(
        "Matching nonempty credential helper setting: {} (value hidden).",
        if helper.is_some_and(|value| !value.is_empty()) {
            "yes"
        } else {
            "no"
        }
    ));

    https.push(
        "The authenticated Git login cannot be determined from local configuration alone.".into(),
    );
    if network {
        if let Some((name, account)) = selected.filter(|(_, account)| account.method == Method::Gh)
        {
            let directory = profiles.entries[name].gh_dir(paths, name);
            auth::verify_github_account(
                host,
                &account.user,
                directory.as_deref(),
                allow_insecure_gh_token_file,
            )?;

            let store_desc = if allow_insecure_gh_token_file {
                "credential store"
            } else if cfg!(target_os = "macos") {
                "Keychain"
            } else {
                "OS keyring"
            };
            verification.push(format!(
                "Managed GitHub login {} verified in {store_desc}.",
                account.user,
            ));
        }
        process::checked(
            git.command(Some(repository))
                .env("GIT_ALLOW_PROTOCOL", "https")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GCM_INTERACTIVE", "never")
                .args(["ls-remote", "--refs", "origin"]),
            "verify HTTPS read access to origin",
        )?;
        verification.push(
            "HTTPS read access verified; read access alone does not establish account identity."
                .into(),
        );
    }
    Ok(())
}

fn clone(ui: &mut Ui, paths: &Paths, store: &Store, url: &str, destination: &Path) -> Result<()> {
    store.verify()?;
    let host = profiles::https_host(url)?;
    let destination = paths.user_path(destination)?;
    crate::common::files::require_regular_ancestors(&destination)?;
    let revision = store.current()?;
    let routes = revision.profiles.matching_routes(&destination);

    let &(name, _, _) = routes
        .last()
        .context("The clone destination is outside registered profile directories.")?;
    ensure!(
        routes
            .iter()
            .any(|(_, _, route)| route.accounts.contains_key(host)),
        "The selected directory has no managed account for {host}."
    );
    let git = Git::find()?;
    let mut command = git.command(None);

    for (_, root, _) in &routes {
        if let Some(adopted) = revision.profiles.adopted.get(*root) {
            command
                .arg("-c")
                .arg(format!("include.path={}", adopted.file.display()));
        }
    }
    if !revision.profiles.entries[name].settings.is_empty() {
        let file = profiles::settings_file(&paths.global, name)?;
        command
            .arg("-c")
            .arg(format!("include.path={}", file.display()));
    }
    for (profile, root, _) in routes {
        let include = revision.config_file(&paths.global, profile, root)?;

        if revision
            .profiles
            .adopted
            .get(root)
            .is_none_or(|adopted| adopted.file != include)
        {
            command
                .arg("-c")
                .arg(format!("include.path={}", include.display()));
        }
        if let Some(overlay) = revision.legacy_credential_file(&paths.global, profile, root)? {
            command
                .arg("-c")
                .arg(format!("include.path={}", overlay.display()));
        }
    }
    ui.suspend()?;

    println!(
        "{}",
        Tone::Heading.stdout(format_args!("Cloning with the {name} profile for {host}."))
    );
    process::interactive(
        command.args(["clone", "--", url]).arg(&destination),
        "profile-aware Git clone",
    )?;
    if ui.is_fullscreen() {
        ui.report(
            "Clone / Complete",
            &[
                format!("Profile: {name}"),
                format!("Host: {host}"),
                format!("Destination: {}", destination.display()),
            ],
            &[],
        )?;
    }
    Ok(())
}

fn remove(ui: &mut Ui, paths: &Paths, store: Store, name: &str, preview: bool) -> Result<()> {
    let profiles = store.current()?.profiles;
    let mut desired = profiles.clone();
    let mut lines = Vec::new();
    ensure!(
        desired.entries.remove(name).is_some(),
        "No managed profile named {name}."
    );
    if desired.entries.is_empty() {
        desired.archive = None;
        desired.keep_original_in_place = false;

        desired.adopted.clear();

        desired.reconciled_global = None;

        desired.prefer_profile_config = false;
    } else if name == "work"
        && let Some(archive) = desired.archive.as_mut()
        && archive.work_only
    {
        lines.push("Removing work restores the original Git settings to global scope.".into());
        archive.work_only = false;
    }
    let plan = store.edit(paths, desired)?;
    lines.push("Repositories and shared credentials are kept by default.".into());
    if !review_plan(
        ui,
        &plan,
        &format!("Remove / Profile: {name}"),
        preview,
        lines,
        "Remove this profile from managed configuration?",
        "Remove profile",
    )? {
        return Ok(());
    }
    let cleanup = if ui.confirm(
        "Review optional repository cleanup?",
        "By default no repositories will be moved to Trash.",
        "Review repository cleanup",
    )? {
        repositories::review(ui, paths, &profiles, name)?
    } else {
        Vec::new()
    };
    commit(ui, paths, store, plan)?;
    repositories::trash_approved(&cleanup)
}
