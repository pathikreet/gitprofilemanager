use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata},
    io::{ErrorKind, Read, Write},
    os::unix::{
        fs::{MetadataExt, symlink},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize, de::IgnoredAny};

use crate::{
    auth,
    common::{
        files,
        paths::{self, Paths},
        process,
        shell::InteractiveShell,
        terminal::Tone,
    },
    profiles::{Profiles, validate_name},
    ui::{Cancelled, Ui},
};

const LAUNCHER_BIN: &str = "gitprofilemanager-gh-bin";

fn launcher_directory(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?.canonicalize().ok()?;
    (parent.file_name()? == LAUNCHER_BIN).then_some(parent)
}

pub fn find() -> Option<PathBuf> {
    process::which_matching("gh", |candidate| launcher_directory(candidate).is_none())
}

pub fn executable() -> Result<PathBuf> {
    find().context("Required executable `gh` was not found on PATH. The gpm launcher does not install GitHub CLI.")
}

pub fn launch(invoked: &OsStr, args: &[OsString]) -> Result<()> {
    let invoked = Path::new(invoked);
    let executable = env::current_exe()?;
    let launcher = if executable.file_name() == Some(OsStr::new("gh")) {
        executable
    } else if invoked == Path::new("gh") {
        process::which("gh").context("Could not locate the gpm GitHub CLI launcher on PATH.")?
    } else {
        invoked.to_path_buf()
    };
    let bin = launcher_directory(&launcher).context("Not a gpm GitHub CLI launcher directory.")?;
    let state = bin.parent().context("Missing launcher state directory.")?;
    let paths = Paths::resolve(Some(state))?;
    let current = crate::state::Store::load(&paths)?.current()?;
    run(&paths, &current.profiles, args)
}

pub fn enable_in_shell(ui: &mut Ui, paths: &Paths) -> Result<()> {
    let bin = paths.state.join(LAUNCHER_BIN);
    let path = paths::text(&bin)?;
    ensure!(
        !path.contains(':'),
        "The GitHub CLI launcher path contains ':', which separates PATH entries."
    );
    let Some(shell) = InteractiveShell::parent(paths)? else {
        eprintln!(
            "{} Run setup directly from interactive zsh or bash to configure PATH.",
            Tone::Warning.stderr("Profile-aware `gh` was not enabled.")
        );
        return Ok(());
    };
    let change = shell.path_change(&paths.home, path)?;
    let already_active = launcher_on_path(paths);
    if change.is_none() && already_active {
        return Ok(());
    }
    let startup = paths::text(&shell.startup)?;
    let detail = if change.is_some() {
        format!("Add the GitProfileManager `gh` launcher to PATH in {startup}.")
    } else {
        format!("The launcher is already configured in {startup}.")
    };
    let approved = ui.review(
        "Setup / Profile-aware GitHub CLI",
        &[detail],
        "Enable profile-aware `gh` in your shell startup file?",
        "Enable shell integration",
    );
    ui.suspend()?;
    let approved = match approved {
        Err(error) if error.is::<Cancelled>() => false,
        result => result?,
    };
    if !approved {
        println!("{}", Tone::Warning.stdout("Shell PATH was not changed."));
        return Ok(());
    }

    let mut shell_output =
        if env::var_os("GITPROFILEMANAGER_SOURCED_SETUP").is_some_and(|value| value == "1") {
            Some(
                fs::OpenOptions::new()
                    .write(true)
                    .open("/dev/fd/3")
                    .context("Open the sourced setup shell's activation channel")?,
            )
        } else {
            None
        };
    install_launcher(paths, &bin)?;
    if let Some(change) = change {
        files::apply(&shell.startup, &change)?;
    }
    if let Some(output) = &mut shell_output {
        writeln!(output, "{startup}")
            .context("Send the approved startup path to the current shell")?;
    } else if !already_active {
        eprintln!(
            "\n{} Your current shell has not loaded profile-aware `gh`.\n\
             Run this at your current prompt:\n  source {}\n\
             Then use `git` and `gh` as usual. No new shell is needed.\n",
            Tone::Warning.stderr("ACTION REQUIRED:"),
            process::shell_word(startup)
        );
    }
    Ok(())
}

fn install_launcher(paths: &Paths, bin: &Path) -> Result<()> {
    private_directory(bin)?;
    let launcher = bin.join("gh");
    match fs::read_link(&launcher) {
        Ok(existing) => ensure!(
            existing == paths.exe,
            "An existing GitHub CLI launcher points to a different executable: {}",
            launcher.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            symlink(&paths.exe, &launcher)
                .with_context(|| format!("Create GitHub CLI launcher {}", launcher.display()))?;
            files::sync_parent(&launcher)?;
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Inspect GitHub CLI launcher {}", launcher.display()));
        }
    }
    Ok(())
}

pub struct LauncherMigration {
    link: PathBuf,
    previous: PathBuf,
}

impl LauncherMigration {
    pub fn inspect(paths: &Paths) -> Result<Option<Self>> {
        let bin = paths.state.join(LAUNCHER_BIN);
        files::require_regular_ancestors(&bin)?;
        if !check_private_parent(&bin)? {
            return Ok(None);
        }
        let link = bin.join("gh");
        let previous = match fs::read_link(&link) {
            Ok(target) if target == paths.exe => return Ok(None),
            Ok(target) => target,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("Inspect {}", link.display())),
        };
        let owner = fs::metadata(&paths.home)?.uid();

        ensure!(
            previous.is_absolute()
                && previous.ends_with(env!("CARGO_BIN_NAME"))
                && fs::metadata(&bin)?.uid() == owner
                && fs::symlink_metadata(&link)?.uid() == owner,
            "Refusing to replace an unexpected GitHub CLI launcher: {}",
            link.display()
        );
        Ok(Some(Self { link, previous }))
    }

    pub fn summary(&self) -> String {
        format!(
            "  Retarget {} (was {})",
            self.link.display(),
            self.previous.display()
        )
    }

    pub fn apply(self, exe: &Path) -> Result<()> {
        let parent = self.link.parent().context("Missing launcher directory.")?;
        let scratch = tempfile::tempdir_in(parent)?;
        let replacement = scratch.path().join("gh");
        symlink(exe, &replacement)?;
        ensure!(
            fs::read_link(&self.link)? == self.previous,
            "The GitHub CLI launcher changed; review installation migration again."
        );
        fs::rename(&replacement, &self.link)
            .with_context(|| format!("Retarget {}", self.link.display()))?;
        files::sync_parent(&self.link)
    }
}

fn launcher_on_path(paths: &Paths) -> bool {
    process::which("gh")
        .and_then(|path| launcher_directory(&path))
        .is_some_and(|bin| bin == paths.state.join(LAUNCHER_BIN))
}

pub fn global_config(paths: &Paths) -> Result<Option<PathBuf>> {
    if find().is_none() {
        return Ok(None);
    }
    let path = if let Some(path) = env::var_os("GH_CONFIG_DIR").filter(|path| !path.is_empty()) {
        paths.user_path(Path::new(&path))?
    } else if let Some(path) = env::var_os("XDG_CONFIG_HOME").filter(|path| !path.is_empty()) {
        paths.user_path(&Path::new(&path).join("gh"))?
    } else {
        paths.home.join(".config/gh")
    };
    for name in ["hosts.yml", "config.yml"] {
        if metadata(&path.join(name))?.is_some() {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

pub fn profile_dir(paths: &Paths, name: &str) -> PathBuf {
    paths.state.join("gh").join(name)
}

#[derive(Deserialize)]
struct Host {
    user: Option<String>,
    users: Option<BTreeMap<String, IgnoredAny>>,
}

fn read_hosts(path: &Path) -> Result<Option<BTreeMap<String, Option<Host>>>> {
    let hosts = path.join("hosts.yml");
    files::require_regular_ancestors(&hosts)?;
    let Some(meta) = metadata(&hosts)? else {
        return Ok(None);
    };

    const LIMIT: u64 = 1_000_000;
    ensure!(
        meta.is_file() && meta.len() < LIMIT,
        "Invalid GitHub CLI account file: {}",
        hosts.display()
    );
    let mut bytes = Vec::new();
    File::open(&hosts)?.take(LIMIT).read_to_end(&mut bytes)?;
    ensure!(
        (bytes.len() as u64) < LIMIT,
        "GitHub CLI account file grew while it was being read."
    );

    serde_yaml_ng::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("Could not read GitHub CLI accounts in {}.", hosts.display()))
}

pub fn active_config(path: Option<&Path>) -> Result<Option<&Path>> {
    let Some(path) = path else {
        return Ok(None);
    };
    Ok(read_hosts(path)?
        .is_some_and(|hosts| {
            hosts.values().flatten().any(|host| {
                host.user
                    .as_ref()
                    .is_some_and(|user| !user.trim().is_empty())
                    || host
                        .users
                        .as_ref()
                        .is_some_and(|users| users.keys().any(|user| !user.trim().is_empty()))
            })
        })
        .then_some(path))
}

pub fn checkout_status(
    paths: &Paths,
    profiles: &Profiles,
    repository: &Path,
    host: &str,
) -> Result<Vec<String>> {
    let account = checkout_account(paths, profiles, repository, host)?;
    let mut lines = Vec::new();
    if let Some(config) = account.config {
        lines.push(format!("Config: {config}"));
    }
    lines.push(match (account.login, account.unavailable) {
        (_, Some(reason)) => format!("Login for {host}: {reason}"),

        (Some(login), None) => {
            format!("Login for {host}: {login} (active in local config; not verified)")
        }
        (None, None) => format!("Login for {host}: no active login in local config."),
    });
    Ok(lines)
}

#[derive(Default)]
pub struct CheckoutAccount {
    pub config: Option<&'static str>,
    pub login: Option<String>,
    pub unavailable: Option<String>,
    pub launcher_bypassed: bool,
}

fn checkout_profile_dir(
    paths: &Paths,
    profiles: &Profiles,
    repository: &Path,
) -> Result<Option<PathBuf>> {
    Ok(profiles
        .matching(&repository.canonicalize()?)
        .and_then(|(name, _, _)| profiles.entries[name].gh_dir(paths, name)))
}

fn host_login(hosts: Option<&BTreeMap<String, Option<Host>>>, host: &str) -> Option<String> {
    hosts?
        .get(host)?
        .as_ref()?
        .user
        .as_deref()
        .filter(|login| !login.trim().is_empty())
        .map(str::to_owned)
}

pub fn profile_login(
    paths: &Paths,
    profiles: &Profiles,
    repository: &Path,
    host: &str,
) -> Result<Option<String>> {
    let Some(directory) = checkout_profile_dir(paths, profiles, repository)? else {
        return Ok(None);
    };
    Ok(host_login(read_hosts(&directory)?.as_ref(), host))
}

pub fn checkout_account(
    paths: &Paths,
    profiles: &Profiles,
    repository: &Path,
    host: &str,
) -> Result<CheckoutAccount> {
    let Some(gh) = process::which("gh").filter(|_| find().is_some()) else {
        return Ok(CheckoutAccount {
            unavailable: Some("GitHub CLI is not on PATH.".into()),
            ..CheckoutAccount::default()
        });
    };
    let launcher = launcher_directory(&gh);
    if launcher.is_some() && !launcher_on_path(paths) {
        return Ok(CheckoutAccount {
            unavailable: Some("The GitHub CLI launcher on PATH uses a different GPM state; account not inspected.".into()),
            ..CheckoutAccount::default()
        });
    }

    let directory = checkout_profile_dir(paths, profiles, repository)?;
    let profile_config = if launcher.is_some() {
        active_config(directory.as_deref())?
    } else {
        None
    };
    let mut account = CheckoutAccount {
        launcher_bypassed: directory.is_some() && launcher.is_none(),
        config: Some(match (profile_config, directory.as_deref(), launcher) {
            (Some(_), _, _) => "profile-specific",
            (None, Some(_), Some(_)) => "global (profile has no local login yet)",
            (None, Some(_), None) => "global (GPM launcher is not first on PATH)",
            (None, None, _) => "global (no profile-specific login)",
        }),
        ..CheckoutAccount::default()
    };

    if profile_config.is_some() {
        if let Err(error) = auth::ensure_no_token_override() {
            account.unavailable = Some(format!("blocked by the GPM launcher. {error}"));
            return Ok(account);
        }
    } else {
        let variables = if host == "github.com" || host.ends_with(".ghe.com") {
            ["GH_TOKEN", "GITHUB_TOKEN"]
        } else {
            ["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"]
        };
        if let Some(variable) = variables
            .into_iter()
            .find(|name| env::var_os(name).is_some_and(|value| !value.is_empty()))
        {
            account.unavailable = Some(format!(
                "overridden by {variable}; token identity not checked."
            ));
            return Ok(account);
        }
    }

    let hosts = match profile_config {
        Some(path) => read_hosts(path)?,
        None => match global_config(paths)? {
            Some(path) => {
                if directory.as_ref() == Some(&path) {
                    account.config = Some("profile-specific (selected by environment)");
                    account.launcher_bypassed = false;
                }
                read_hosts(&path)?
            }
            None => None,
        },
    };

    account.login = host_login(hosts.as_ref(), host);
    Ok(account)
}

fn run(paths: &Paths, profiles: &Profiles, args: &[OsString]) -> Result<()> {
    let gh = executable()?;
    let mut command = Command::new(gh);
    if let Some((name, _, _)) = profiles.matching(&env::current_dir()?.canonicalize()?)
        && profiles.entries[name].gh_isolated
    {
        validate_name(name)?;
        let directory = profile_dir(paths, name);
        let login = matches!(args, [auth, login, ..] if auth == "auth" && login == "login");
        if login || active_config(Some(&directory))?.is_some() {
            auth::ensure_no_token_override()?;
            if login {
                private_directory(
                    directory
                        .parent()
                        .context("Missing GitHub CLI config parent")?,
                )?;
                files::require_regular_ancestors(&directory)?;
                match metadata(&directory)? {
                    Some(meta) => ensure!(meta.is_dir(), "GitHub CLI config is not a directory."),
                    None => private_directory(&directory)?,
                }
            }
            command.env("GH_CONFIG_DIR", directory);
        }
    }
    Err(command.args(args).exec()).context("Run GitHub CLI")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigMove {
    source: PathBuf,
    target: PathBuf,
    stamp: Stamp,
    files: BTreeMap<String, Stamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
}

impl From<Metadata> for Stamp {
    fn from(meta: Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        }
    }
}

impl ConfigMove {
    pub fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.source) || path.starts_with(&self.target)
    }

    pub fn prepare(paths: &Paths, source: &Path, name: &str) -> Result<Self> {
        validate_name(name)?;
        ensure!(
            source.starts_with(&paths.home)
                && source != paths.home
                && !source.starts_with(&paths.state)
                && !paths.state.starts_with(source)
                && !paths.global.starts_with(source),
            "The global GitHub CLI directory is not a separate config folder under HOME."
        );
        let target = profile_dir(paths, name);
        let (stamp, files) =
            snapshot(source)?.context("The global GitHub CLI folder is missing.")?;
        ensure!(!files.is_empty(), "No GitHub CLI configuration to move.");
        let owner = fs::metadata(&paths.home)?.uid();
        ensure!(
            fs::metadata(source)?.uid() == owner,
            "The global GitHub CLI directory must be owned by the current user."
        );
        for parent in target.ancestors().skip(1) {
            if let Some(meta) = metadata(parent)? {
                ensure!(
                    meta.dev() == stamp.device,
                    "GitHub CLI configuration can only be moved on the same filesystem."
                );
                break;
            }
        }
        let movement = Self {
            source: source.to_path_buf(),
            target,
            stamp,
            files,
        };
        movement.verify_ready()?;
        Ok(movement)
    }

    pub fn summary(&self) -> [String; 2] {
        [
            format!("  Move GitHub CLI configuration: {} -> {}", self.source.display(), self.target.display()),
            "    All logins in that folder move together. Other profiles may need a new global login. Enable profile-aware `gh` to use the moved login.".into(),
        ]
    }

    pub fn verify_ready(&self) -> Result<()> {
        ensure!(
            self.pending()?,
            "The GitHub CLI configuration was already moved. Review setup again."
        );
        Ok(())
    }

    pub fn pending(&self) -> Result<bool> {
        files::require_regular_ancestors(&self.target)?;
        check_private_parent(
            self.target
                .parent()
                .context("Missing GitHub CLI config parent")?,
        )?;
        let target = metadata(&self.target)?;

        // A completed rename preserves the directory's identity, even if gh writes to it before recovery.
        if target.as_ref().is_some_and(|meta| {
            meta.is_dir() && meta.dev() == self.stamp.device && meta.ino() == self.stamp.inode
        }) {
            return Ok(false);
        }
        if target.is_none()
            && snapshot(&self.source)?
                .as_ref()
                .is_some_and(|(stamp, files)| *stamp == self.stamp && *files == self.files)
        {
            return Ok(true);
        }
        anyhow::bail!(
            "GitHub CLI source or destination changed since review; neither will be overwritten."
        )
    }

    pub fn apply(&self) -> Result<()> {
        if self.pending()? {
            private_directory(
                self.target
                    .parent()
                    .context("Missing GitHub CLI config parent")?,
            )?;
            renameat_with(CWD, &self.source, CWD, &self.target, RenameFlags::NOREPLACE).context(
                "Move GitHub CLI config directory without overwriting an existing folder",
            )?;
        }
        files::sync_parent(&self.source)?;
        files::sync_parent(&self.target)
    }
}

fn snapshot(path: &Path) -> Result<Option<(Stamp, BTreeMap<String, Stamp>)>> {
    files::require_regular_ancestors(path)?;
    let Some(directory) = metadata(path)? else {
        return Ok(None);
    };
    ensure!(
        directory.is_dir(),
        "Not a GitHub CLI directory: {}",
        path.display()
    );
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let filename = entry.file_name();
        let name = filename
            .to_str()
            .context("The GitHub CLI directory contains a non-UTF-8 filename.")?;
        let meta = fs::symlink_metadata(entry.path())?;
        ensure!(
            matches!(name, "hosts.yml" | "config.yml")
                && meta.is_file()
                && meta.nlink() == 1
                && meta.uid() == directory.uid(),
            "The GitHub CLI directory contains other or linked files. Keep it global and sign in separately for the profile."
        );
        entries.insert(name.to_owned(), meta.into());
    }
    Ok(Some((directory.into(), entries)))
}

fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Inspect {}", path.display())),
    }
}

fn private_directory(path: &Path) -> Result<()> {
    files::require_regular_ancestors(path)?;
    if !check_private_parent(path)? {
        files::make_directory(path, 0o700)?;
    }
    Ok(())
}

fn check_private_parent(path: &Path) -> Result<bool> {
    match metadata(path)? {
        Some(meta) => {
            ensure!(
                meta.is_dir() && meta.mode() & 0o777 == 0o700,
                "GitHub CLI config parent must be private (mode 0700): {}",
                path.display()
            );
            Ok(true)
        }
        None => Ok(false),
    }
}
