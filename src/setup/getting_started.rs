use super::{
    Discovery, Draft, Git, Options, PathBuf, Paths, Plan, Profiles, Reconciliation, Result,
    ReviewMode, ReviewOutcome, Route, Row, Store, Ui, adopt_profile, archive_original, choose_node,
    confirm_cancel, edit_accounts, ensure, global_route, path_label, prompt_author, reconcile,
    reconcile_gh, validate_root,
};

const REUSE: &str = "Getting Started / Step 1 of 5 / Start with your existing Git setup";
const FOLDER: &str = "Getting Started / Step 2 of 5 / Choose a folder";
const GIT: &str = "Getting Started / Step 3 of 5 / Keep your existing Git settings";
const GH: &str = "Getting Started / Step 4 of 5 / GitHub CLI sign-in (optional)";

enum Step {
    Reuse,
    Folder,
    Git,
    GitHub,
    Review,
}

pub(super) fn run(
    ui: &mut Ui,
    paths: &Paths,
    git: &Git,
    store: &Store,
    current: &Profiles,
    options: Options<'_>,
    discovered: &Discovery,
) -> Result<Option<Plan>> {
    let mut draft = Draft::from_saved(current, options.reconciliation);
    draft.allow_insecure_gh_token_file = options.allow_insecure_gh_token_file;
    let global = global_route(git)?;
    let mut priority_chosen = false;
    let mut step = Step::Reuse;
    loop {
        step = match step {
            Step::Reuse => {
                let adopted = draft.profiles.adopted.len();
                let mut rows = vec![if adopted > 0 {
                    (
                        Row::new(
                            "Continue with adopted folders",
                            format!(
                                "{adopted} staged. Their Git settings and sign-in stay in place."
                            ),
                        ),
                        true,
                    )
                } else if global.name.is_empty() || global.email.is_empty() {
                    (
                        Row::new(
                            "Set up a profile for a folder",
                            "Use any available Git name or email and enter what's missing.",
                        ),
                        true,
                    )
                } else {
                    (
                        Row::new(
                            "Reuse my current Git name and email",
                            format!(
                                "{} <{}>. You can confirm or edit these before saving.",
                                global.name, global.email
                            ),
                        ),
                        true,
                    )
                }];
                if discovered
                    .candidates
                    .keys()
                    .any(|root| draft.can_adopt(root))
                {
                    rows.insert(
                        usize::from(adopted > 0),
                        (
                            Row::new("Adopt a folder already configured in Git", "Reuse a folder's existing name, email, and sign-in settings. Nothing is moved."),
                            false,
                        ),
                    );
                }
                match choose_node(
                    ui,
                    REUSE,
                    "A profile tells Git which settings to use in a folder. Nothing changes until you approve the review.",
                    rows,
                    0,
                )? {
                    Some((_, true)) => Step::Folder,
                    Some((_, false)) => {
                        adopt_profile(ui, paths, &mut draft, discovered, Some(options.initial))?;
                        Step::Reuse
                    }
                    None if confirm_cancel(ui)? => return Ok(None),
                    None => Step::Reuse,
                }
            }
            Step::Folder => match folder(ui, paths, &mut draft, options.initial, &global)? {
                Some(true) => Step::Git,
                Some(false) => Step::Folder,
                None => Step::Reuse,
            },
            Step::Git => {
                if matches!(draft.reconciliation, Reconciliation::New { .. })
                    && draft.reconciliation_pending()
                {
                    if draft.reconciliation.can_keep_in_place() {
                        draft.profiles.keep_original_in_place = true;
                    } else {
                        archive_original(paths, &mut draft, false)?;
                    }
                }
                match git_settings(ui, paths, &mut draft, &mut priority_chosen)? {
                    Some(true) => Step::GitHub,
                    Some(false) => Step::Git,
                    None => Step::Folder,
                }
            }
            Step::GitHub => match github(ui, paths, &mut draft)? {
                Some(true) => Step::Review,
                Some(false) => Step::GitHub,
                None => Step::Git,
            },
            Step::Review => match draft.review(ui, paths, store, ReviewMode::Guided)? {
                Some(ReviewOutcome::Approved(plan)) => return Ok(Some(*plan)),
                Some(ReviewOutcome::Advanced) => {
                    return draft.run(ui, paths, git, store, options.initial, discovered);
                }
                None => Step::GitHub,
            },
        };
    }
}

fn folder(
    ui: &mut Ui,
    paths: &Paths,
    draft: &mut Draft<'_>,
    initial: &str,
    global: &Route,
) -> Result<Option<bool>> {
    let existing = draft.profiles.entries.get(initial).and_then(|profile| {
        profile
            .routes
            .iter()
            .find(|(root, _)| !draft.profiles.adopted.contains_key(*root))
    });
    let mut rows = Vec::new();
    let count = draft.profiles.routes().count();
    if count > 0 {
        rows.push((
            Row::new(
                "Continue with the staged folders",
                if count == 1 {
                    "One folder is ready. No repositories will be moved.".into()
                } else {
                    format!("{count} folders are ready. No repositories will be moved.")
                },
            ),
            true,
        ));
    }
    if count == 0 || existing.is_some() {
        rows.push((
            match existing {
                Some((root, _)) => {
                    Row::new("Edit folder or commit identity", path_label(paths, root))
                }
                None => Row::new(
                    format!("Choose a folder for {initial}"),
                    "Pick where you keep these repositories, for example ~/Projects/Work.",
                ),
            },
            false,
        ));
    }
    match choose_node(
        ui,
        FOLDER,
        "Git uses a profile in repositories under its folder. Repositories elsewhere keep their existing settings.",
        rows,
        0,
    )? {
        Some((_, true)) => return Ok(Some(true)),
        None => return Ok(None),
        Some((_, false)) => {}
    }

    let (previous, mut route) = existing
        .map(|(root, route)| (Some(root.clone()), route.clone()))
        .unwrap_or_else(|| (None, global.clone()));
    let default = previous
        .as_deref()
        .map(|root| path_label(paths, root))
        .unwrap_or_default();
    let root = |value: &str| -> Result<PathBuf> {
        let root = validate_root(paths, &draft.profiles, initial, value)?;
        ensure!(
            !draft.profiles.has_route(&root) || previous.as_ref() == Some(&root),
            "This folder already belongs to a staged profile."
        );
        Ok(root)
    };
    let Some(value) = ui.input(FOLDER, "Folder path (existing or new)", &default, |value| {
        root(value).map(|_| ())
    })?
    else {
        return Ok(Some(false));
    };
    let root = root(&value)?;

    let Some((name, email)) = prompt_author(
        ui,
        "Getting Started / Step 2 of 5 / Confirm your commit identity",
        &route,
    )?
    else {
        return Ok(Some(false));
    };
    route.name = name;
    route.email = email;

    let auth = vec![
        (
            if route.accounts.is_empty() {
                Row::new(
                    "Continue without changing sign-in",
                    "Keep your current Git authentication, including SSH or an existing HTTPS login.",
                )
            } else {
                Row::new(
                    "Continue with the staged HTTPS accounts",
                    "Keep the login choices you've already made for this folder.",
                )
            },
            false,
        ),
        (
            Row::new(
                "Set up an HTTPS account for this folder",
                "Choose which login Git should use for pull and push. This is separate from the name and email on commits.",
            ),
            true,
        ),
    ];

    let Some((_, configure)) = choose_node(
        ui,
        "Getting Started / Step 2 of 5 / Git sign-in (optional)",
        "You only need to configure this if you want Git to use a specific HTTPS account here.",
        auth,
        0,
    )?
    else {
        return Ok(Some(false));
    };
    if configure {
        edit_accounts(ui, &mut route.accounts)?;
    }

    let routes = &mut draft
        .profiles
        .entries
        .entry(initial.to_owned())
        .or_default()
        .routes;
    if let Some(previous) = previous {
        routes.remove(&previous);
    }
    routes.insert(root, route);
    Ok(Some(true))
}

fn git_settings(
    ui: &mut Ui,
    paths: &Paths,
    draft: &mut Draft<'_>,
    priority_chosen: &mut bool,
) -> Result<Option<bool>> {
    enum Choice {
        Continue(bool),
        Scope,
    }
    let generated = draft
        .profiles
        .routes()
        .any(|(_, root, _)| !draft.profiles.adopted.contains_key(root));
    let mut rows = vec![(
        Row::new(
            "Keep Git's current priority",
            "Leave the order of your existing Git settings unchanged.",
        ),
        Choice::Continue(false),
    )];
    if generated {
        rows.insert(0, (
            Row::new("Use profile settings first (recommended)", "In a profile folder, prefer its commit identity and managed account. Keep global settings as a fallback."),
            Choice::Continue(true),
        ));
    }
    if matches!(draft.reconciliation, Reconciliation::New { .. })
        && draft.profiles.adopted.is_empty()
    {
        rows.push((
            Row::new(
                "Change where existing Git settings apply",
                "Only change this if your original settings should apply to work folders alone.",
            ),
            Choice::Scope,
        ));
    }
    let selected =
        usize::from(generated && !draft.profiles.prefer_profile_config && *priority_chosen);
    let scope = if draft
        .profiles
        .archive
        .as_ref()
        .is_some_and(|archive| archive.work_only)
    {
        "Your existing settings will only apply inside work folders."
    } else {
        "Your existing global settings will stay available to all repositories."
    };
    match choose_node(ui, GIT, scope, rows, selected)? {
        Some((_, Choice::Continue(prefer))) => {
            draft.profiles.prefer_profile_config = prefer;
            *priority_chosen = true;
            Ok(Some(true))
        }
        Some((_, Choice::Scope)) => {
            reconcile(ui, paths, draft)?;
            Ok(Some(false))
        }
        None => Ok(None),
    }
}

fn github(ui: &mut Ui, paths: &Paths, draft: &mut Draft<'_>) -> Result<Option<bool>> {
    enum Choice {
        Continue,
        Configure,
        Reset,
    }
    let changed = draft.gh_move.is_some()
        || draft
            .profiles
            .entries
            .values()
            .any(|profile| profile.gh_isolated);
    let mut rows = vec![
        (
            if changed {
                Row::new(
                    "Continue with staged GitHub CLI settings",
                    "Nothing will move or sign in before you apply the review.",
                )
            } else {
                Row::new(
                    "Keep GitHub CLI as it is (recommended)",
                    "No new login or shell changes. Choose this if you don't use gh.",
                )
            },
            Choice::Continue,
        ),
        (
            Row::new(
                "Configure a profile login for GitHub CLI",
                "Use a separate gh login for a folder, or move your existing gh configuration into a profile.",
            ),
            Choice::Configure,
        ),
    ];
    if changed {
        rows.push((
            Row::new(
                "Undo staged GitHub CLI changes",
                "Keep using your current GitHub CLI setup.",
            ),
            Choice::Reset,
        ));
    }
    match choose_node(
        ui,
        GH,
        "This only configures the gh command. Your Git commit name, email, and Git sign-in are separate.",
        rows,
        0,
    )? {
        Some((_, Choice::Continue)) => Ok(Some(true)),
        Some((_, Choice::Configure)) => {
            reconcile_gh(ui, paths, draft)?;
            Ok(Some(false))
        }
        Some((_, Choice::Reset)) => {
            draft.gh_move = None;
            for profile in draft.profiles.entries.values_mut() {
                profile.gh_isolated = false;
            }
            Ok(Some(false))
        }
        None => Ok(None),
    }
}
