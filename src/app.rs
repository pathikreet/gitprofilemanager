use std::{collections::BTreeMap, env, path::Path};

use anyhow::{Context, Result, ensure};

use crate::{
    Operation, auth,
    common::{git::Git, paths::Paths, process, terminal},
    gh_cli,
    profiles::{self, Method, Profiles},
    repositories, setup,
    state::{Drift, Plan, Store},
    ui::{Row, Selection, Ui},
};

pub fn run(paths: &Paths, operation: Operation, plain: bool, findings: &[String]) -> Result<()> {
    Ui::run(plain, findings, |ui| run_command(ui, paths, operation))
}

fn run_command(ui: &mut Ui, paths: &Paths, operation: Operation) -> Result<()> {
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
        } => setup(ui, paths, store, &profile, preview),
        Operation::List => {
            let current = store.current()?;

            let warnings = current.first_changed_path()?.into_iter().map(|path| format!(
                "[Drift Detected] Warning: {} differs from saved state. Run `gpm setup --preview` to see what can stay as-is or move to a profile.",
                path.display()
            )).collect::<Vec<_>>();
            ui.report(
                "List / Managed profiles",
                &profile_lines(&current.profiles),
                &warnings,
            )
        }

        Operation::Check {
            repository,
            network,
        } => check(ui, paths, &store, &repository, network),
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
        Operation::History => {
            let warnings = store.current()?.first_changed_path()?.into_iter().map(|path| format!(
                    "Warning: {} differs from the history below. Run `gpm setup --preview` to review scope choices.",
                    path.display()
            )).collect::<Vec<_>>();
            let mut lines = vec!["initial (protected baseline)".into()];
            lines.extend(store.revisions().map(|revision| {
                format!(
                    "{}: {} profiles",
                    revision.id,
                    revision.profiles.entries.len()
                )
            }));
            ui.report("History / Revisions", &lines, &warnings)
        }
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
    let plan = store.rollback(paths, revision, initial)?;
    let (title, question) = if initial {
        (
            "Restore / Original Git configuration",
            "Restore the original Git configuration?",
        )
    } else {
        ("Rollback / Review revision", "Restore this configuration?")
    };
    if review_plan(
        ui,
        &plan,
        title,
        preview,
        Vec::new(),
        question,
        "Restore configuration",
    )? {
        commit(ui, paths, store, plan)?;
    }
    Ok(())
}

fn setup(ui: &mut Ui, paths: &Paths, store: Store, name: &str, preview: bool) -> Result<()> {
    profiles::validate_name(name)?;
    let current = store.current()?;
    let git = Git::find()?;
    let gh_lines = gh_reconciliation_lines(paths)?;
    let reconciliation = setup::Reconciliation::inspect(paths, &git, &store, &current.profiles)?;
    let user_config = current.profiles.user_config(store.original()?);
    let discovery = crate::adopt::discover(paths, &git, &user_config, &current.profiles)?;
    if preview {
        let mut lines = inspection_lines(paths, &git)?;
        lines.extend(profile_lines(&current.profiles));
        lines.extend(gh_lines);
        lines.push(if current.profiles.prefer_profile_config {
            "Git profile priority: profile settings take priority and global settings remain a fallback. Apply setup to update older layouts.".into()
        } else {
            format!("In the setup tree, choose {} > {} to keep global settings as a fallback.", setup::GIT_PROFILE_PRIORITY, setup::PRIORITISE_PROFILE_SETTINGS)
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
        eprintln!("{notice}");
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
        "In the setup tree, choose Reconcile GitHub CLI configuration to keep it as-is or move it to a profile.".into(),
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
        println!("Migration canceled; Git configuration was not changed.");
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
                false,
            )?
            else {
                ui.suspend()?;
                println!(
                    "Left the changes untouched. gpm will ask again before changing Git settings or cloning."
                );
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
        println!("Run your original command again to continue. Only reconciliation was applied.");
    } else if !preview {
        ui.suspend()?;
        println!(
            "Left the changes untouched. gpm will ask again before changing Git settings or cloning."
        );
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
        for (host, account) in &route.accounts {
            lines.push(format!(
                "  {host}: {} ({})",
                account.user,
                account.method.label()
            ));
        }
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
        println!("Transaction recovered.");
    }
    Ok(())
}

fn commit(ui: &mut Ui, paths: &Paths, store: Store, plan: Plan) -> Result<()> {
    ui.suspend()?;
    store.commit(plan)?;
    Store::load(paths)?.verify()?;
    Git::find()?.config(Some(&paths.home), &["--includes", "--list", "--name-only"])?;
    println!("Configuration applied. Use `check <repository>` to verify effective Git settings.");
    Ok(())
}

fn check(
    ui: &mut Ui,
    paths: &Paths,
    store: &Store,
    repository: &Path,
    network: bool,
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
            auth::verify_github_account(host, &account.user, directory.as_deref())?;

            verification.push(format!(
                "Managed GitHub login {} verified in Keychain.",
                account.user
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
    println!("Cloning with the {name} profile for {host}.");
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
