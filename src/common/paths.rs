use std::{
    env, fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

use super::files::require_regular_ancestors;

pub const USER_BIN: &str = ".local/bin";
pub const LEGACY_PACKAGE_EXECUTABLE: &str = "/usr/local/bin/gpm";
pub const STATE_MANIFEST: &str = "manifest.json";

pub struct Paths {
    pub home: PathBuf,
    pub global: PathBuf,
    pub state: PathBuf,
    pub exe: PathBuf,
}

impl Paths {
    pub fn resolve(state: Option<&Path>) -> Result<Self> {
        let home = home_dir()?;
        let cwd = env::current_dir()?.canonicalize()?;
        let exe = env::current_exe()?.canonicalize()?;
        let global = global_config(&home, &cwd)?;

        let state = match state {
            Some(path) => absolute(&home, &cwd, path)?,
            None => crate::state_location::default_state(&home, &exe, &global)?,
        };
        ensure!(state != home, "The state directory cannot be HOME.");
        ensure!(
            !global.starts_with(&state) && !state.starts_with(&global),
            "The state directory and global Git config must be separate."
        );
        require_regular_ancestors(&state)?;
        let owner = fs::metadata(&home)?.uid();
        let existing_parent = std::iter::once(state.as_path())
            .chain(state.ancestors().skip(1))
            .find(|path| path.exists())
            .context("No existing parent for the state directory")?;
        let metadata = fs::metadata(existing_parent)?;
        ensure!(
            metadata.is_dir() && metadata.uid() == owner,
            "The state directory must be under a directory owned by the current user."
        );
        Ok(Self {
            home,
            global,
            state,
            exe,
        })
    }

    pub fn user_path(&self, path: &Path) -> Result<PathBuf> {
        absolute(&self.home, &env::current_dir()?, path)
    }
}

pub fn home_dir() -> Result<PathBuf> {
    fs::canonicalize(env::var_os("HOME").context("HOME is unset")?)
        .context("Could not resolve HOME")
}

pub fn global_config(home: &Path, cwd: &Path) -> Result<PathBuf> {
    if let Some(path) = env::var_os("GIT_CONFIG_GLOBAL") {
        return absolute(home, cwd, Path::new(&path));
    }
    Ok(resolve_global_config(
        home,
        env::var_os("XDG_CONFIG_HOME").as_deref(),
    ))
}

fn resolve_global_config(home: &Path, xdg_config_home: Option<&std::ffi::OsStr>) -> PathBuf {
    let dotfile = home.join(".gitconfig");
    if dotfile.symlink_metadata().is_ok() {
        return dotfile;
    }
    let xdg = xdg_config_home
        .filter(|value| !value.is_empty())
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .map_or_else(
            || home.join(".config/git/config"),
            |path| path.join("git/config"),
        );
    if xdg.symlink_metadata().is_ok() {
        return xdg;
    }
    dotfile
}

pub fn portable_bin<'a>(home: &Path, exe: &'a Path) -> Option<&'a Path> {
    exe.parent()
        .filter(|bin| bin.ends_with("bin") && bin.starts_with(home))
}

pub fn text(path: &Path) -> Result<&str> {
    let value = path.to_str().context("The path is not valid UTF-8")?;
    ensure!(
        !value.chars().any(char::is_control),
        "Control characters in paths are not supported."
    );
    Ok(value)
}

pub fn absolute(home: &Path, cwd: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(!path.as_os_str().is_empty(), "An empty path is not valid.");
    let path = if path == Path::new("~") {
        home.to_path_buf()
    } else if let Ok(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        cwd.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::Normal(_) => normalized.push(component),
            Component::CurDir => {}
            Component::ParentDir => bail!("Use a path without '..': {}", path.display()),
            Component::Prefix(_) => bail!("Unsupported path prefix: {}", path.display()),
        }
    }
    text(&normalized)?;
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_config_falls_back_to_xdg_only_when_gitconfig_missing() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let home = sandbox.path().canonicalize()?;
        let dotfile = home.join(".gitconfig");
        let default_xdg = home.join(".config/git/config");
        let custom_root = sandbox.path().join("xdg");
        let custom_xdg = custom_root.join("git/config");

        // Neither exists: default to ~/.gitconfig for new files.
        assert_eq!(resolve_global_config(&home, None), dotfile);

        // XDG default exists, ~/.gitconfig does not: use XDG.
        fs::create_dir_all(default_xdg.parent().unwrap())?;
        fs::write(&default_xdg, "")?;
        assert_eq!(resolve_global_config(&home, None), default_xdg);
        assert_eq!(
            resolve_global_config(&home, Some(std::ffi::OsStr::new("relative"))),
            default_xdg
        );

        // Custom absolute XDG_CONFIG_HOME exists: prefer it.
        fs::create_dir_all(custom_xdg.parent().unwrap())?;
        fs::write(&custom_xdg, "")?;
        assert_eq!(
            resolve_global_config(&home, Some(custom_root.as_os_str())),
            custom_xdg
        );

        // ~/.gitconfig exists: always prefer ~/.gitconfig.
        fs::write(&dotfile, "")?;
        assert_eq!(
            resolve_global_config(&home, Some(custom_root.as_os_str())),
            dotfile
        );
        Ok(())
    }
}
