use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

use crate::{
    common::{
        files::{self, Change, Image},
        paths::{self, Paths, STATE_MANIFEST, USER_BIN},
        process,
        terminal::{self, Tone},
    },
    profiles::has_managed_header,
    state::Store,
    ui::Ui,
};

const CHOICE_FILE: &str = ".gitprofilemanager-state-dir";
const CHOOSE: &str = "Run `gpm state` to select an existing state directory, or pass `--state-dir` to use one for this command.";

fn legacy_package_executable() -> Option<&'static Path> {
    #[cfg(target_os = "macos")]
    {
        Some(Path::new(paths::LEGACY_PACKAGE_EXECUTABLE))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn shared(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library/Application Support/GitProfileManager")
    }
    #[cfg(not(target_os = "macos"))]
    {
        xdg_state_dir(home, env::var_os("XDG_STATE_HOME").as_deref())
    }
}

#[cfg(any(test, not(target_os = "macos")))]
fn xdg_state_dir(home: &Path, xdg_state_home: Option<&std::ffi::OsStr>) -> PathBuf {
    xdg_state_home
        .filter(|value| !value.is_empty())
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .map_or_else(
            || home.join(".local/state/gitprofilemanager"),
            |path| path.join("gitprofilemanager"),
        )
}

fn has_manifest(dir: &Path) -> Result<bool> {
    let path = dir.join(STATE_MANIFEST);
    match fs::symlink_metadata(&path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("Inspect {}", path.display())),
    }
}

fn known_states(home: &Path, exe: &Path, previous: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut candidates = vec![shared(home), home.join(USER_BIN).join(".gitprofilemanager")];
    for bin in std::iter::once(exe)
        .chain(previous.iter().map(PathBuf::as_path))
        .filter_map(|exe| paths::portable_bin(home, exe))
    {
        let dir = bin.join(".gitprofilemanager");
        if !candidates.contains(&dir) {
            candidates.push(dir);
        }
    }
    let mut saved = Vec::new();
    for dir in candidates {
        if has_manifest(&dir)? {
            saved.push(dir);
        }
    }
    Ok(saved)
}

pub fn installed_binaries(home: &Path) -> Result<Vec<PathBuf>> {
    let mut standard = vec![home.join(USER_BIN).join("gpm")];
    if let Some(legacy) = legacy_package_executable() {
        standard.insert(0, legacy.to_path_buf());
    }
    let mut found = Vec::new();
    for path in process::on_path("gpm").chain(
        standard
            .into_iter()
            .filter(|path| process::is_executable(path)),
    ) {
        let exe = path
            .canonicalize()
            .with_context(|| format!("Resolve {}", path.display()))?;
        if !found.contains(&exe) {
            found.push(exe);
        }
    }
    Ok(found)
}

fn choice_file(home: &Path) -> Result<Image> {
    let path = home.join(CHOICE_FILE);
    let image = Image::capture(&path)?;
    ensure!(
        matches!(image, Image::Missing | Image::File { mode: 0o600, .. }),
        "State selection must be a private regular file: {}",
        path.display()
    );
    Ok(image)
}

fn selected(home: &Path) -> Result<Option<PathBuf>> {
    let Image::File { bytes, .. } = choice_file(home)? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).context("Read the saved state directory")?;
    let path = Path::new(text);
    ensure!(
        path.is_absolute(),
        "The saved state directory must be absolute."
    );
    let dir = paths::absolute(home, home, path)?;
    ensure!(
        has_manifest(&dir)?,
        "No saved state at {}. Run `gpm state --state-dir <existing-directory>` to choose another.",
        dir.display()
    );
    Ok(Some(dir))
}

fn managed_global(global: &Path) -> Result<bool> {
    Ok(matches!(Image::capture(global)?, Image::File { bytes, .. } if has_managed_header(&bytes)))
}

pub fn default_state(home: &Path, exe: &Path, global: &Path) -> Result<PathBuf> {
    let supported = legacy_package_executable().is_some_and(|legacy| exe == legacy)
        || paths::portable_bin(home, exe).is_some();
    let missing_install_message = if cfg!(target_os = "macos") {
        "Install the gpm package, use a stable, user-owned bin directory, or pass --state-dir."
    } else {
        "Install gpm in a stable, user-owned bin directory, or pass --state-dir."
    };
    ensure!(supported, "{missing_install_message}");
    if let Some(dir) = selected(home)? {
        return Ok(dir);
    }
    let default = shared(home);

    let known = known_states(home, exe, &installed_binaries(home)?)?;
    match known.as_slice() {
        [dir] if dir == &default => Ok(default),
        [] if !managed_global(global)? => Ok(default),
        [] => bail!(
            "Git is already managed, but its original state directory was not found. {CHOOSE}"
        ),
        dirs => {
            let locations = dirs
                .iter()
                .map(|dir| dir.display().to_string())
                .collect::<Vec<_>>();
            bail!(
                "Confirm which state to reuse: {}. {CHOOSE}",
                locations.join(", ")
            )
        }
    }
}

fn check_existing(dir: &Path) -> Result<Paths> {
    let paths = Paths::resolve(Some(dir))?;
    ensure!(
        has_manifest(&paths.state)?,
        "No saved state at {}.",
        paths.state.display()
    );
    Store::load(&paths).with_context(|| format!("Validate state at {}", paths.state.display()))?;
    Ok(paths)
}

fn remember(dir: &Path) -> Result<()> {
    let paths = check_existing(dir)?;
    files::apply(
        &paths.home.join(CHOICE_FILE),
        &Change {
            before: choice_file(&paths.home)?,
            after: Image::config(paths::text(&paths.state)?.as_bytes()),
        },
    )?;

    println!(
        "{} {}",
        Tone::Success.stdout("Reusing state at"),
        paths.state.display()
    );
    Ok(())
}

pub fn choose(ui: &mut Ui, explicit: Option<&Path>) -> Result<()> {
    if let Some(dir) = explicit {
        return remember(dir);
    }
    let home = paths::home_dir()?;
    let exe = env::current_exe()?.canonicalize()?;

    let previous = installed_binaries(&home)?;

    for path in previous.iter().filter(|path| **path != exe) {
        println!(
            "{} {}",
            Tone::Heading.stdout("Found existing gpm at"),
            path.display()
        );
    }
    if let Some(dir) = selected(&home)? {
        check_existing(&dir)?;
        println!(
            "{} {}",
            Tone::Success.stdout("Reusing state at"),
            dir.display()
        );
        return Ok(());
    }
    let known = known_states(&home, &exe, &previous)?;
    let default = shared(&home);
    if known.as_slice() == [default.as_path()] {
        check_existing(&default)?;
        println!(
            "{} {}",
            Tone::Success.stdout("Reusing state at"),
            default.display()
        );
        return Ok(());
    }
    if known.is_empty() && !managed_global(&paths::global_config(&home, &env::current_dir()?)?)? {
        println!(
            "{} {}",
            Tone::Heading.stdout("New installations use state at"),
            default.display()
        );
        return Ok(());
    }

    for dir in &known {
        println!(
            "{} {}",
            Tone::Heading.stdout("Found saved state at"),
            dir.display()
        );
    }
    terminal::require().context(
        "State selection is required. Run `gpm state` in a terminal, or provide the existing directory with `--state-dir` (installer: `GITPROFILEMANAGER_STATE_DIR`).",
    )?;
    let mut options = known
        .iter()
        .map(|dir| format!("Reuse {}", dir.display()))
        .collect::<Vec<_>>();
    options.extend([
        "Enter another existing state directory".into(),
        "Cancel".into(),
    ]);

    let choice = ui.choose(
        "State / Select which profiles and history to keep using",
        &options,
        0,
    )?;
    let dir = if let Some(dir) = choice.and_then(|index| known.get(index)) {
        dir.clone()
    } else if choice == Some(known.len()) {
        let Some(dir) = ui.input(
            "State / Reuse an existing directory",
            "Existing state directory",
            "",
            |input| check_existing(Path::new(input)).map(|_| ()),
        )?
        else {
            bail!("State selection canceled; no state was changed.");
        };
        PathBuf::from(dir)
    } else {
        bail!("State selection canceled; no state was changed.");
    };
    ui.suspend()?;
    remember(&dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_and_shell_installs_require_and_respect_the_same_legacy_choice() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let home = sandbox.path().canonicalize()?;
        let global = home.join(".gitconfig");
        let legacy = home.join(".local/bin/.gitprofilemanager");
        let mut executables = vec![home.join(USER_BIN).join("gpm")];
        if let Some(legacy) = legacy_package_executable() {
            executables.insert(0, legacy.to_path_buf());
        }
        for exe in &executables {
            assert_eq!(default_state(&home, exe, &global)?, shared(&home));
        }

        fs::create_dir_all(&legacy)?;
        fs::write(legacy.join(STATE_MANIFEST), b"existing state")?;
        for exe in &executables {
            let error = default_state(&home, exe, &global).unwrap_err().to_string();
            assert!(error.contains(paths::text(&legacy)?));
            assert!(error.contains("gpm state"));
        }
        files::atomic_file(
            &home.join(CHOICE_FILE),
            0o600,
            paths::text(&legacy)?.as_bytes(),
        )?;
        for exe in &executables {
            assert_eq!(default_state(&home, exe, &global)?, legacy);
        }
        assert!(!shared(&home).exists());
        Ok(())
    }

    #[test]
    fn xdg_state_dir_respects_spec() {
        use std::ffi::OsStr;

        let home = Path::new("/home/alice");
        let default = home.join(".local/state/gitprofilemanager");
        assert_eq!(xdg_state_dir(home, None), default);
        assert_eq!(xdg_state_dir(home, Some(OsStr::new(""))), default);
        assert_eq!(xdg_state_dir(home, Some(OsStr::new("relative"))), default);
        assert_eq!(
            xdg_state_dir(home, Some(OsStr::new("./state"))),
            default
        );
        assert_eq!(
            xdg_state_dir(home, Some(OsStr::new("/var/lib/alice-state"))),
            PathBuf::from("/var/lib/alice-state/gitprofilemanager")
        );
    }
}
