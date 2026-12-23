use std::{
    env, fs,
    io::{self, ErrorKind, IsTerminal},
    os::unix::fs::{MetadataExt, symlink},
    path::Path,
};

use anyhow::{Context, Result, ensure};

use crate::{
    common::{files, files::Image, paths, process, shell::InteractiveShell, terminal},
    state_location::installed_binaries,
};

fn path_notice(label: &str, message: std::fmt::Arguments<'_>) {
    if terminal::stderr_supports_color() {
        eprintln!("\n\x1b[1;93m{label}\x1b[0m\n  {message}\n");
    } else {
        eprintln!("\n{label}\n  {message}\n");
    }
}

fn select_launcher(home: &Path, bin: &Path, executable: &Path) -> Result<()> {
    match Image::capture(bin)? {
        Image::Missing => files::make_directory(bin, 0o700)?,
        Image::Directory { mode: 0o700 }
            if fs::metadata(bin)?.uid() == fs::metadata(home)?.uid() => {}
        _ => anyhow::bail!(
            "Launcher directory must be private and user-owned: {}",
            bin.display()
        ),
    }

    for entry in fs::read_dir(bin)? {
        ensure!(
            entry?.file_name() == "gpm",
            "Unexpected content in launcher directory: {}",
            bin.display()
        );
    }
    let launcher = bin.join("gpm");
    match fs::read_link(&launcher) {
        Ok(existing) if existing == executable => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("Inspect {}", launcher.display())),
    }
    let stage = tempfile::tempdir_in(bin)?;
    let link = stage.path().join("gpm");
    symlink(executable, &link)?;
    fs::rename(link, &launcher).with_context(|| format!("Select {}", executable.display()))?;
    files::sync_parent(&launcher)
}

pub fn choose() -> Result<()> {
    let home = paths::home_dir()?;
    let binaries = installed_binaries(&home)?;
    if binaries.len() < 2 {
        if process::which("gpm").is_none()
            && let Some(exe) = binaries.first()
            && let Some(bin) = exe.parent()
        {
            println!("Add {} to PATH to run gpm by name.", bin.display());
        }
        return Ok(());
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        println!(
            "Multiple gpm binaries found. PATH was not changed. Run `gpm path` in a terminal to choose one."
        );
        return Ok(());
    }
    let Some(shell) = InteractiveShell::ancestor(&home)? else {
        println!(
            "Multiple gpm binaries found. PATH was not changed. Run `gpm path` from zsh or Bash to choose one."
        );
        return Ok(());
    };

    let running = env::current_exe()?.canonicalize()?;
    let mut options = vec!["Skip; leave PATH unchanged".to_string()];
    options.extend(binaries.iter().map(|exe| {
        let note = if exe == &running { " (this copy)" } else { "" };
        format!("Prefer {}{note}", exe.display())
    }));
    path_notice(
        "IMPORTANT: PATH CHOOSES WHICH GPM RUNS",
        format_args!(
            "If you prefer another copy, plain `gpm` will run that copy instead of {}.",
            running.display()
        ),
    );
    let prompt = format!(
        "Which gpm should take precedence in {}?",
        shell.startup.display()
    );
    let choice = terminal::choice_at(&prompt, &options, 0)?;
    let Some(executable) = choice.checked_sub(1).and_then(|index| binaries.get(index)) else {
        println!("PATH was not changed.");
        return Ok(());
    };
    let bin = home.join(".gitprofilemanager-bin");
    let dir = paths::text(&bin)?;
    ensure!(
        !dir.contains(':'),
        "The launcher directory contains a PATH separator."
    );
    let change = shell.gpm_path_change(&home, dir)?;
    select_launcher(&home, &bin, executable)?;
    if let Some(change) = change {
        files::apply(&shell.startup, &change)?;
    }
    println!(
        "Selected {}. No installed copy was removed.",
        executable.display()
    );

    if executable != &running {
        let direct = process::shell_word(paths::text(&running)?);
        path_notice(
            "WARNING: THIS COPY WILL NOT BE USED BY DEFAULT",
            format_args!(
                "Once this PATH choice is active, plain `gpm` will run {}.\n  To run this copy directly, use {direct}. To switch later, run {direct} path.",
                executable.display()
            ),
        );
    }

    if process::which("gpm").as_deref() != Some(bin.join("gpm").as_path()) {
        println!(
            "ACTION REQUIRED: Run this in your current shell to use the selected copy:\n  source {}",
            process::shell_word(paths::text(&shell.startup)?)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_change_the_preferred_copy_without_replacing_binaries() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let home = sandbox.path().canonicalize()?;
        let bin = home.join(".gitprofilemanager-bin");
        let first = home.join("first-gpm");
        let second = home.join("second-gpm");
        fs::write(&first, "first")?;
        fs::write(&second, "second")?;
        select_launcher(&home, &bin, &first)?;
        assert_eq!(fs::read_link(bin.join("gpm"))?, first);
        select_launcher(&home, &bin, &second)?;
        assert_eq!(fs::read_link(bin.join("gpm"))?, second);
        fs::write(bin.join("git"), "unrelated")?;
        assert!(select_launcher(&home, &bin, &first).is_err());
        assert_eq!(fs::read_link(bin.join("gpm"))?, second);
        assert_eq!(fs::read_to_string(first)?, "first");
        assert_eq!(fs::read_to_string(second)?, "second");
        Ok(())
    }
}
