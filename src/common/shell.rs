use std::{
    env,
    fs,

    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};

use super::{
    files::{Change, Image},
    paths::{self, Paths},
    process,
};

pub struct InteractiveShell {
    pub startup: PathBuf,
}

impl InteractiveShell {

    pub fn parent(paths: &Paths) -> Result<Option<Self>> {
        Self::detect(&paths.home, false)
    }

    pub fn ancestor(home: &Path) -> Result<Option<Self>> {
        Self::detect(home, true)
    }

    fn detect(home: &Path, search_ancestors: bool) -> Result<Option<Self>> {
        let Some(pid) = rustix::process::getppid() else {
            return Ok(None);
        };
        let mut pid = pid.as_raw_nonzero().get();
        while pid > 1 {
            let id = pid.to_string();
            let ps = |field: &str| -> Result<String> {
                let result = process::checked(
                    Command::new("/bin/ps").args(["-p", &id, "-o", field]),
                    "identify the current shell",
                )?;
                Ok(String::from_utf8(result.stdout)?.trim().to_owned())
            };
            let command = ps("comm=")?;
            let executable = Path::new(command.trim_start_matches('-'));
            if let Some(name) = executable.file_name().and_then(|name| name.to_str())
                && matches!(name, "zsh" | "bash")
            {
                let startup = if name == "zsh" {
                    let root = env::var_os("ZDOTDIR")
                        .filter(|value| !value.is_empty())
                        .map(|value| paths::absolute(home, &env::current_dir()?, Path::new(&value)))
                        .transpose()?
                        .unwrap_or_else(|| home.to_path_buf());
                    root.join(".zshrc")
                } else if is_login_shell(&ps("command=")?) {
                    bash_login_file(home)?
                } else {
                    home.join(".bashrc")
                };
                return Ok(Some(Self { startup }));
            }
            if !search_ancestors {
                break;
            }
            pid = ps("ppid=")?
                .parse()
                .context("Read the parent shell process ID")?;
        }
        Ok(None)
    }

    pub fn path_change(&self, home: &Path, bin: &str) -> Result<Option<Change>> {
        self.launcher_path_change(home, bin, "gh", "gh launcher")
    }

    pub fn gpm_path_change(&self, home: &Path, bin: &str) -> Result<Option<Change>> {
        self.launcher_path_change(home, bin, "gpm", "gpm selection")
    }

    fn launcher_path_change(
        &self,
        home: &Path,
        bin: &str,
        tool: &str,
        label: &str,
    ) -> Result<Option<Change>> {
        ensure!(
            self.startup.starts_with(home),
            "Shell startup file is outside HOME: {}",
            self.startup.display()
        );
        let before = Image::capture(&self.startup)?;
        if let Image::File { mode, .. } = &before {
            ensure!(
                fs::metadata(&self.startup)?.uid() == fs::metadata(home)?.uid()
                    && mode & 0o022 == 0,
                "Shell startup file must be owned by you and not writable by others: {}",
                self.startup.display()
            );
        }
        startup_change(before, bin, tool, label)
            .with_context(|| format!("Review {}", self.startup.display()))
    }
}

fn is_login_shell(command: &str) -> bool {
    let mut args = command.split_whitespace();
    args.next().is_some_and(|argv0| argv0.starts_with('-'))
        || args.any(|arg| {
            arg == "--login"
                || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('l'))
        })
}

fn bash_login_file(home: &Path) -> Result<PathBuf> {
    for name in [".bash_profile", ".bash_login", ".profile"] {
        let path = home.join(name);
        if path
            .try_exists()
            .with_context(|| format!("Inspect {}", path.display()))?
        {
            return Ok(path);
        }
    }
    Ok(home.join(".bash_profile"))
}

fn startup_change(before: Image, bin: &str, tool: &str, label: &str) -> Result<Option<Change>> {
    let marker = format!("# >>> GitProfileManager: {label} >>>");
    let (mode, original) = match &before {
        Image::Missing => (0o600, &[][..]),
        Image::File { mode, bytes } => (*mode, bytes.as_slice()),
        Image::Directory { .. } => anyhow::bail!("The shell startup path is a directory."),
    };
    let directory = process::shell_word(bin);
    let launcher = process::shell_word(&format!("{bin}/{tool}"));
    let block = format!(
        "{marker}\nif [ -x {launcher} ] && [ \"${{PATH%%:*}}\" != {directory} ]; then\n    export PATH={directory}${{PATH:+\":$PATH\"}}\nfi\n# <<< GitProfileManager: {label} <<<\n"
    );
    if original
        .split(|byte| *byte == b'\n')
        .any(|line| line == marker.as_bytes())
    {
        ensure!(
            original
                .windows(block.len())
                .any(|window| window == block.as_bytes()),
            "An existing GitProfileManager PATH block differs. Remove it manually before enabling this launcher."
        );
        return Ok(None);
    }

    let mut bytes = original.to_vec();
    if !bytes.is_empty() {
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.push(b'\n');
    }
    bytes.extend(block.as_bytes());
    Ok(Some(Change {
        before,
        after: Image::File { mode, bytes },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_the_launcher_without_replacing_existing_settings_or_duplicating_it() -> Result<()> {

        let directory = tempfile::tempdir()?;
        let home = directory.path().canonicalize()?;
        let startup = home.join(".zshrc");
        let original = b"export PATH='/custom tools/bin':\"$PATH\"";
        fs::write(&startup, original)?;
        let bin = "/my state/it's local/bin";

        let shell = InteractiveShell {
            startup: startup.clone(),
        };
        let change = shell.path_change(&home, bin)?.context("expected an edit")?;
        let mode = fs::metadata(&startup)?.mode() & 0o777;
        super::super::files::apply(&startup, &change)?;
        let result = fs::read(&startup)?;
        assert!(result.starts_with(original));
        assert_eq!(fs::metadata(&startup)?.mode() & 0o777, mode);
        assert!(shell.path_change(&home, bin)?.is_none());
        assert!(shell.path_change(&home, "/other/bin").is_err());
        assert_eq!(fs::read(startup)?, result);
        Ok(())
    }

    #[test]
    fn preserves_bash_login_startup_file_precedence() -> Result<()> {
        let home = tempfile::tempdir()?;
        let login = home.path().join(".bash_login");
        let profile = home.path().join(".profile");
        fs::write(&profile, "")?;
        assert!(is_login_shell("-bash"));
        assert!(is_login_shell("/bin/bash --login"));
        assert!(!is_login_shell("/bin/bash -i"));
        assert_eq!(bash_login_file(home.path())?, profile);
        fs::write(&login, "")?;
        assert_eq!(bash_login_file(home.path())?, login);
        Ok(())
    }
}
