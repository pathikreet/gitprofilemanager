use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use anyhow::{Context, Result, ensure};

pub fn which(name: &str) -> Option<PathBuf> {

    which_matching(name, |_| true)
}

pub fn which_matching(name: &str, accept: impl Fn(&Path) -> bool) -> Option<PathBuf> {

    on_path(name).find(|path| accept(path))
}

pub fn on_path(name: &str) -> impl Iterator<Item = PathBuf> + '_ {
    env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|dir| dir.is_absolute())
        .map(move |dir| dir.join(name))
        .filter(|path| is_executable(path))
}

pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

pub fn available(name: &str) -> Result<PathBuf> {
    which(name).with_context(|| format!("Required executable `{name}` was not found on PATH."))
}

pub fn quiet(command: &mut Command, action: &str) -> Result<Output> {
    command
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Run {action}"))
}

pub fn checked(command: &mut Command, action: &str) -> Result<Output> {
    let result = quiet(command, action)?;
    ensure!(
        result.status.success(),
        "{action} failed ({})",
        result.status
    );
    Ok(result)
}

pub fn interactive(command: &mut Command, action: &str) -> Result<()> {
    let result = command.status().with_context(|| format!("Run {action}"))?;
    ensure!(result.success(), "{action} failed ({result})");
    Ok(())
}

pub fn command(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command.env("LC_ALL", "C");
    command
}

pub fn shell_word(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
