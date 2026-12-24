use std::{
    env, fs,
    io::{self, ErrorKind, IsTerminal},
    os::unix::fs::MetadataExt,
    path::Path,
};

use anyhow::{Context, Result, ensure};

use crate::{
    common::{
        files::{self, Image},
        paths::{self, Paths, USER_BIN},
        process,
        shell::{InteractiveShell, LEGACY_GPM_LAUNCHER_DIR, LEGACY_GPM_MARKER},
        terminal::Tone,
    },
    gh_cli::LauncherMigration,
    state::Store,
    ui::Ui,
};

pub fn migrate(ui: &mut Ui, paths: &Paths, store: Store, preview: bool) -> Result<()> {
    let uid = rustix::process::geteuid().as_raw();
    let bin = paths::portable_bin(&paths.home, &paths.exe)
        .context("Run installation migration from the new user-owned bin directory.")?;
    ensure!(
        uid != 0
            && fs::metadata(&paths.home)?.uid() == uid
            && fs::metadata(bin)?.uid() == uid
            && fs::metadata(&paths.exe)?.uid() == uid,
        "Run installation migration as the owner of the per-user installation."
    );

    let migration = store.installation_migration(paths)?;
    let launcher = LauncherMigration::inspect(paths)?;
    if migration.is_none() && launcher.is_none() {
        return Ok(());
    }
    if migration.is_none() {
        store.verify()?;
    }

    let mut lines = vec![format!(
        "Migrate managed profiles in {} to {}:",
        paths.state.display(),
        paths.exe.display()
    )];
    if let Some((plan, previous)) = &migration {
        lines.extend(previous.iter().map(|path| {
            format!(
                "  Replace managed credential references to {}",
                path.display()
            )
        }));
        lines.extend(plan.summary());
    }
    if let Some(launcher) = &launcher {
        lines.push(launcher.summary());
    }
    if preview {
        return ui.report("Install / Migrate managed helpers", &lines, &[]);
    }

    if let Some((heading, details)) = lines.split_first() {
        println!("{}", Tone::Heading.stdout(heading));
        for line in details {
            println!("{line}");
        }
    }
    if let Some((plan, _)) = migration {
        store.commit(plan)?;
    }
    if let Some(launcher) = launcher {
        launcher
            .apply(&paths.exe)
            .context("Could not retarget the managed gh launcher. Resolve the error and rerun `gpm migrate-install`.")?;
    }

    println!(
        "{} Previous binaries, credentials, and history were kept.",
        Tone::Success.stdout("Managed profiles now use the new installation.")
    );
    Ok(())
}

fn retire_legacy_launcher(home: &Path) -> Result<()> {
    let bin = home.join(LEGACY_GPM_LAUNCHER_DIR);
    match Image::capture(&bin)? {
        Image::Missing => return Ok(()),
        Image::Directory { mode: 0o700 }
            if fs::metadata(&bin)?.uid() == fs::metadata(home)?.uid() => {}
        _ => anyhow::bail!(
            "Refusing to modify the old launcher directory {}",
            bin.display()
        ),
    }
    let launcher = bin.join("gpm");
    match fs::symlink_metadata(&launcher) {
        Ok(metadata) if metadata.is_symlink() => {
            fs::remove_file(&launcher)
                .with_context(|| format!("Remove old launcher {}", launcher.display()))?;
            files::sync_parent(&launcher)
        }
        Ok(_) => anyhow::bail!("The old launcher is not a symlink: {}", launcher.display()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("Inspect {}", launcher.display())),
    }
}

pub fn configure(ui: &mut Ui, yes: bool, login_shell: Option<&Path>) -> Result<()> {
    let home = paths::home_dir()?;
    if yes {
        let uid = rustix::process::geteuid().as_raw();
        ensure!(
            uid != 0 && fs::metadata(&home)?.uid() == uid,
            "Run automatic PATH setup as the user who owns {}.",
            home.display()
        );
    }
    let bin = home.join(USER_BIN);
    let executable = bin.join("gpm");
    ensure!(
        process::is_executable(&executable),
        "No per-user install at {}. For a manual install, add its bin directory to PATH yourself.",
        executable.display()
    );
    ensure!(
        !paths::text(&bin)?.contains(':'),
        "The install directory contains a PATH separator."
    );

    let on_path = login_shell.is_none()
        && env::split_paths(&env::var_os("PATH").unwrap_or_default()).any(|entry| entry == bin);
    if yes && on_path {
        return Ok(());
    }
    if !yes && (!io::stdin().is_terminal() || !io::stderr().is_terminal()) {
        if !on_path {
            println!(
                "{} Shell files were not changed.",
                Tone::Warning.stdout(format_args!(
                    "Add {} to PATH to run gpm by name.",
                    bin.display()
                ))
            );
        }
        return Ok(());
    }

    let shell = if let Some(executable) = login_shell {
        InteractiveShell::login(&home, executable)?
    } else {
        match InteractiveShell::ancestor(&home)? {
            Some(shell) => shell,

            None if yes => {
                let executable = env::var_os("SHELL")
                    .filter(|value| !value.is_empty())
                    .context(
                        "No zsh or Bash shell found. Run the installer from a supported shell.",
                    )?;
                InteractiveShell::login(&home, Path::new(&executable))?
            }
            None => {
                if !on_path {
                    println!(
                        "{} Run `gpm add-to-path` from zsh or Bash to update your startup file.",
                        Tone::Warning.stdout(format_args!(
                            "Add {} to PATH to run gpm by name.",
                            bin.display()
                        ))
                    );
                }
                return Ok(());
            }
        }
    };
    let change = shell.gpm_path_change(&home)?;
    let has_legacy = change.as_ref().is_some_and(|change| matches!(
        &change.before,
        Image::File { bytes, .. }
            if bytes.split(|byte| *byte == b'\n').any(|line| line == LEGACY_GPM_MARKER.as_bytes())
    ));
    if let Some(change) = change
        && (!on_path || has_legacy)
    {
        let detail = format!(
            "Update PATH in {} to use {} without adding duplicate entries.",
            shell.startup.display(),
            bin.display()
        );
        if yes {
            println!("{}", Tone::Heading.stdout(detail));
        } else {
            let approved = ui.confirm("Update your shell startup file?", &detail, "Update PATH")?;
            ui.suspend()?;
            if !approved {
                println!("{}", Tone::Warning.stdout("PATH was not changed."));
                return Ok(());
            }
        }
        files::apply(&shell.startup, &change)?;
        if has_legacy {
            retire_legacy_launcher(&home)?;
        }
    }
    if !on_path {
        println!(
            "{} Run this in your current shell to load the PATH setting:\n  source {}",
            Tone::Warning.stdout("ACTION REQUIRED:"),
            process::shell_word(paths::text(&shell.startup)?)
        );
    }
    if let Some(other) = process::which("gpm")
        && other != executable
    {
        println!(
            "{} That installation was not changed. Run `type -a gpm` to check the order.",
            Tone::Warning.stdout(format_args!(
                "Another gpm is on PATH at {}.",
                other.display()
            ))
        );
    }
    Ok(())
}
