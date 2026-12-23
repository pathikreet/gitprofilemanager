use std::{
    collections::BTreeMap,
    env,
    path::Path,
};

use anyhow::{Context, Result, ensure};

use crate::{
    Operation,
    auth,
    common::{git::Git, paths::Paths, process, terminal},

    gh_cli,
    profiles::{self, Method, Profiles},
    repositories,
    setup,

    state::{Drift, Plan, Store},
};

pub fn run(paths: &Paths, operation: Operation) -> Result<()> {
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
        println!("Review external Git changes before continuing this command.");

        if matches!(operation, Operation::Setup { .. }) {
            show_gh_reconciliation(paths)?;
        }

        if matches!(
            operation,
            Operation::Rollback {
                revision: None,
                initial: false,
                ..
            }
        ) {
            println!(
                "Approval adds a revision. Use `gpm history` to choose which revision to restore afterward."
            );
        }
        return reconcile(paths, &Git::find()?, store, preview);
    }
    match operation {

        Operation::Setup {
            migrate: true,
            preview,
            ..
        } => migrate(paths, store, preview),
        Operation::Setup {
            profile, preview, ..
        } => setup(paths, store, &profile, preview),
        Operation::List => {

            let current = store.current()?;
            if let Some(path) = current.first_changed_path()? {

                let badge = if terminal::stderr_supports_color() {
                    "\x1b[31;5mDrift Detected\x1b[0m"
                } else {
                    "Drift Detected"
                };
                eprintln!(
                    "[{badge}] Warning: {} differs from saved state. Run `gpm setup --preview` to see what can stay as-is or move to a profile.",
                    path.display()
                );
            }
            show_profiles(&current.profiles);
            Ok(())
        }

        Operation::Check {
            repository,
            network,
        } => check(paths, &store, &repository, network),
        Operation::Remove { profile, preview } => remove(paths, store, &profile, preview),

        Operation::Uninstall { preview } => crate::uninstall::run(paths, &store, preview),
        Operation::MigrateInstall { preview } => crate::install_path::migrate(paths, store, preview),

        Operation::Rollback {
            revision,
            initial,
            preview,
        } => rollback(paths, store, revision, initial, preview),
        Operation::Nuke { preview } => rollback(paths, store, None, true, preview),
        Operation::History => {

            if let Some(path) = store.current()?.first_changed_path()? {
                eprintln!(
                    "Warning: {} differs from the history below. Run `gpm setup --preview` to review scope choices.",
                    path.display()
                );
            }
            println!("initial (protected baseline)");
            for revision in store.revisions() {
                println!(
                    "{}: {} profiles",
                    revision.id,
                    revision.profiles.entries.len()
                );
            }
            Ok(())
        }
        Operation::Recover { preview } => {
            for (path, change) in store.recovery()? {
                println!(
                    "  {} {}",
                    change.after.operation(&change.before),
                    path.display()
                );
            }

            if let Some(movement) = store.recovery_gh_move() {
                movement.show();
            }
            if !preview {
                terminal::require()?;
                if terminal::confirm("Finish this previously approved transaction?")? {
                    store.recover()?;
                    Store::load(paths)?.verify()?;
                    println!("Transaction recovered.");
                }
            }
            Ok(())
        }
        Operation::Clone { url, destination } => clone(paths, &store, &url, &destination),

        Operation::State | Operation::AddToPath { .. } => {
            unreachable!("Install choices are dispatched before state resolution")
        }

        Operation::SetupShell => {
            unreachable!("Shell setup script is dispatched before state resolution")
        }

        Operation::CredentialHelper { .. } => {
            unreachable!("Credential helper is dispatched before state resolution")
        }
    }
}

fn rollback(
    paths: &Paths,
    store: Store,
    revision: Option<u64>,
    initial: bool,
    preview: bool,
) -> Result<()> {
    let plan = store.rollback(paths, revision, initial)?;
    plan.show();
    let question = if initial {
        "Restore the original Git configuration?"
    } else {
        "Restore this configuration?"
    };
    if !preview && approve(&plan, question)? {
        commit(paths, store, plan)?;
    }
    Ok(())
}

fn setup(paths: &Paths, store: Store, name: &str, preview: bool) -> Result<()> {
    profiles::validate_name(name)?;
    let current = store.current()?;
    let git = Git::find()?;

    inspect(paths, &git)?;
    show_profiles(&current.profiles);

    show_gh_reconciliation(paths)?;

    let reconciliation = setup::Reconciliation::inspect(paths, &git, &store, &current.profiles)?;
    if reconciliation.can_keep_in_place() {
        println!(
            "Detected existing directory-based includeIf rules. Setup can keep them in the global Git config."
        );
    }

    let user_config = current.profiles.user_config(store.original()?);
    let discovery = crate::adopt::discover(paths, &git, &user_config, &current.profiles)?;
    if !discovery.candidates.is_empty() {
        println!(
            "Existing directory profiles available to adopt: {}. Setup can reuse their author and authentication settings.",
            discovery.candidates.len()
        );
    }
    for notice in &discovery.notices {
        eprintln!("{notice}");
    }
    if preview {
        return Ok(());
    }
    terminal::require()?;

    let Some(plan) = setup::wizard(
        paths,
        &git,
        &store,
        &current.profiles,
        name,
        reconciliation,
        discovery,
    )?
    else {
        return Ok(());
    };
    if !plan.is_empty() {
        commit(paths, store, plan)?;
    }
    if Store::load(paths)?
        .current()?
        .profiles
        .entries
        .values()
        .any(|profile| profile.gh_isolated)
    {

        gh_cli::enable_in_shell(paths).context(
            "Profiles are saved, but configuring the shell startup file did not complete",
        )?;
    }
    Ok(())
}

fn show_gh_reconciliation(paths: &Paths) -> Result<()> {
    if let Some(path) = gh_cli::global_config(paths)? {
        println!(
            "Detected global GitHub CLI configuration at {} (credentials hidden).",
            path.display()
        );
        println!(
            "In the setup tree, choose Reconcile GitHub CLI configuration to keep it as-is or move it to a profile."
        );
    }
    Ok(())
}

fn migrate(paths: &Paths, store: Store, preview: bool) -> Result<()> {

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
        println!("No migration is needed; saved profiles already use the current config format.");
        return Ok(());
    }

    println!("Migrate saved profile configuration:");
    show_profiles(&profiles);
    plan.show();
    println!("Original snapshots and retained revisions will be kept for rollback.");
    if !preview {
        if approve(&plan, "Apply this migration for all saved profiles?")? {
            commit(paths, store, plan)?;
        } else {
            println!("Migration canceled; Git configuration was not changed.");
        }
    }
    Ok(())
}

fn reconcile(paths: &Paths, git: &Git, store: Store, preview: bool) -> Result<()> {
    let Some(review) = store
        .reconcile(paths, git)
        .context("Left the changes as-is. Until you resolve the change below, gpm will not write Git settings or clone with a profile")?
    else {
        println!("No external changes remain. Run your original command again to continue.");
        return Ok(());
    };
    if !preview {
        terminal::require()
            .context("Run `gpm setup --preview` to see scope choices without editing")?;
    }
    println!("Reconcile changes made outside gpm (values hidden):");
    for (name, root) in &review.adopted {
        println!(
            "  Adopt {name} at {} as-is. Its include stays tied to that directory.",
            root.display()
        );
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
        println!("  {label} [{scope}]");
        println!("    Keep as-is: {pitfall}");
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
            println!("    {reason}");
            continue;
        }
        if preview {
            println!(
                "    Or move to: {} (may replace settings there).",
                targets.join(", ")
            );
        } else {
            let mut labels = vec![format!("Keep as-is ({scope})")];
            labels.extend(
                targets
                    .iter()
                    .map(|name| format!("Move to profile {name} (may replace settings)")),
            );
            let choice = terminal::choice_at("Where should this change apply?", &labels, 0)?;
            if let Some(index_in_targets) = choice.checked_sub(1) {
                let target = targets[index_in_targets];
                moves.insert(index, target.to_owned());
                println!(
                    "    Move to {target}. The change will no longer apply from its current source."
                );
            }
        }
    }
    let plan = store.plan_reconciliation(paths, git, &review, &moves)?;
    plan.show();
    println!("The protected original and prior revisions remain available for rollback.");

    if !preview {
        if approve(&plan, "Apply this reconciliation as a new revision?")? {
            commit(paths, store, plan)?;
            println!(
                "Run your original command again to continue. Only reconciliation was applied."
            );
        } else {
            println!(
                "Left the changes untouched. gpm will ask again before changing Git settings or cloning."
            );
        }
    }
    Ok(())
}

fn inspect(paths: &Paths, git: &Git) -> Result<()> {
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
    println!("Global routing entry point: {}", paths.global.display());
    println!(
        "Git config scopes: {}",
        scopes.into_iter().collect::<Vec<_>>().join(", ")
    );
    println!(
        "Detected {includes} include and {helpers} credential helper entries (values hidden)."
    );
    for variable in [
        "GIT_CONFIG_GLOBAL",
        "XDG_CONFIG_HOME",
        "GH_CONFIG_DIR",
        "GIT_CONFIG_COUNT",
    ] {
        if env::var_os(variable).is_some() {
            println!("Configuration environment override set: {variable}");
        }
    }
    Ok(())
}

fn show_profiles(profiles: &Profiles) {
    if profiles.entries.is_empty() {
        println!("No managed profiles.");
    }
    for (profile, root, route) in profiles.routes() {
        println!("{profile}  {}", root.display());
        println!("  author: {} <{}>", route.name, route.email);

        if let Some(branch) = &profiles.entries[profile].default_branch {
            println!("  initial branch: {branch}");
        }

        if let Some(rule) = profiles.adopted.get(root) {
            let mode = if rule.in_place {
                "managed in place"
            } else {
                "borrowed Git settings"
            };
            println!("  {mode}: {}", rule.file.display());
        }
        for (host, account) in &route.accounts {
            println!("  {host}: {} ({})", account.user, account.method.label());
        }
    }
}

fn approve(plan: &Plan, question: &str) -> Result<bool> {
    if plan.is_empty() {
        println!("No configuration changes are needed.");
        return Ok(false);
    }
    terminal::require()?;
    terminal::confirm(question)
}

fn commit(paths: &Paths, store: Store, plan: Plan) -> Result<()> {

    store.commit(plan)?;
    Store::load(paths)?.verify()?;
    Git::find()?.config(Some(&paths.home), &["--includes", "--list", "--name-only"])?;
    println!("Configuration applied. Use `check <repository>` to verify effective Git settings.");
    Ok(())
}

fn check(paths: &Paths, store: &Store, repository: &Path, network: bool) -> Result<()> {
    let revision = store.current()?;
    let changed = revision.first_changed_path()?;
    if let Some(path) = changed {
        eprintln!(
            "Warning: managed config differs from the saved revision at {}. \
             Profile labels come from saved state; Git settings below come from the live config. \
             Run `gpm setup --preview` to review scope choices.",
            path.display()
        );
        if network {
            eprintln!("Skipping the network check until the configuration difference is resolved.");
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
    check_repository(

        paths,
        &git,
        &repository,
        &gitdir,
        &revision.profiles,
        network && changed.is_none(),
    )?;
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
) -> Result<()> {
    let routes = profiles.matching_routes(gitdir);
    match routes.last() {
        Some(&(name, root, _)) => {
            println!("Profile: {name} ({})", root.display());

            if profiles.entries[name].gh_isolated {
                println!(
                    "Profile GitHub CLI (gh): separate login configured (requires the GPM launcher)."
                );
            } else {
                println!("Profile GitHub CLI (gh): global config (no separate login).");
            }
        }
        None => println!("Profile: unmanaged"),
    }
    for key in ["user.name", "user.email"] {
        match git.config(Some(repository), &["--show-origin", "--get", key])? {
            Some(value) => match value.split_once('\t') {
                Some((origin, value)) => println!("{key}: {value} ({origin})"),
                None => println!("{key}: {value}"),
            },
            None => println!("{key}: not set"),
        }
    }
    let Some(url) = git.origin(repository)? else {
        ensure!(!network, "The repository has no origin remote.");
        println!("No origin remote; no HTTPS route to inspect.");
        return Ok(());
    };
    let host = match profiles::https_host(&url) {
        Ok(host) => host,
        Err(error) if network => return Err(error).context("Cannot verify remote access"),
        Err(_) => {
            println!("Origin is not a supported HTTPS URL; no managed HTTPS route was inspected.");
            return Ok(());
        }
    };

    let mut accounts = BTreeMap::new();
    for &(name, _, route) in &routes {
        accounts.extend(
            route
                .accounts
                .iter()
                .map(|(host, account)| (host.as_str(), (name, account))),
        );
    }
    let selected = accounts.remove(host);
    let account = selected.map(|(_, account)| account);
    if let Some(account) = account {
        println!(
            "Configured HTTPS account for {host}: {} ({})",
            account.user,
            account.method.label()
        );

    } else if routes
        .iter()
        .any(|(_, root, _)| profiles.adopted.contains_key(*root))
    {

        println!(
            "Origin HTTPS credentials for {host}: existing Git settings (kept as-is by adoption; no GPM account enrolled for this host)."
        );
    } else {
        println!("Origin host {host} has no managed credential route.");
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
            println!(
                "Warning: the effective credential username differs from the managed account."
            );
        }
        println!("Matching credential username is set (value hidden).");
    }
    println!(
        "Matching nonempty credential helper setting: {} (value hidden).",
        if helper.is_some_and(|value| !value.is_empty()) {
            "yes"
        } else {
            "no"
        }
    );

    if !accounts.is_empty() {
        println!("Configured HTTPS accounts for other hosts (not used by origin):");
        for (host, (_, account)) in accounts {
            println!("  {host}: {} ({})", account.user, account.method.label());
        }
    }
    if network {

        if let Some((name, account)) = selected.filter(|(_, account)| account.method == Method::Gh)
        {
            let directory = profiles.entries[name].gh_dir(paths, name);
            auth::verify_github_account(host, &account.user, directory.as_deref())?;
            println!("GitHub account verified in Keychain.");
        }
        process::checked(
            git.command(Some(repository))
                .env("GIT_ALLOW_PROTOCOL", "https")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GCM_INTERACTIVE", "never")
                .args(["ls-remote", "--refs", "origin"]),
            "verify HTTPS read access to origin",
        )?;
        println!(
            "HTTPS read access verified; read access alone does not establish account identity."
        );
    }
    Ok(())
}

fn clone(paths: &Paths, store: &Store, url: &str, destination: &Path) -> Result<()> {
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
    }
    println!("Cloning with the {name} profile for {host}.");
    process::interactive(
        command.args(["clone", "--", url]).arg(destination),
        "profile-aware Git clone",
    )
}

fn remove(paths: &Paths, store: Store, name: &str, preview: bool) -> Result<()> {
    let profiles = store.current()?.profiles;
    let mut desired = profiles.clone();
    ensure!(
        desired.entries.remove(name).is_some(),
        "No managed profile named {name}."
    );
    if desired.entries.is_empty() {

        desired.archive = None;
        desired.keep_original_in_place = false;

        desired.adopted.clear();

        desired.reconciled_global = None;
    } else if name == "work"
        && let Some(archive) = desired.archive.as_mut()
        && archive.work_only
    {
        println!("Removing work restores the original Git settings to global scope.");
        archive.work_only = false;
    }
    let plan = store.edit(paths, desired)?;
    plan.show();
    println!("Repositories and shared credentials are kept by default.");
    if preview || !approve(&plan, "Remove this profile from managed configuration?")? {
        return Ok(());
    }
    let cleanup = if terminal::confirm("Review optional repository cleanup?")? {
        repositories::review(paths, &profiles, name)?
    } else {
        Vec::new()
    };
    commit(paths, store, plan)?;
    repositories::trash_approved(&cleanup)
}
