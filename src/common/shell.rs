use std::{
    env, fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[cfg(any(test, not(target_os = "linux")))]
use std::process::Command;

use anyhow::{Context, Result, ensure};

use super::{
    files::{Change, Image},
    paths::{self, Paths},
    process,
};

pub struct InteractiveShell {
    pub startup: PathBuf,
}

pub const LEGACY_GPM_LAUNCHER_DIR: &str = ".gitprofilemanager-bin";
pub const LEGACY_GPM_MARKER: &str = "# >>> GitProfileManager: gpm selection >>>";
const GPM_LABEL: &str = "gpm PATH";

impl InteractiveShell {
    pub fn parent(paths: &Paths) -> Result<Option<Self>> {
        Self::detect(&paths.home, false)
    }

    pub fn ancestor(home: &Path) -> Result<Option<Self>> {
        Self::detect(home, true)
    }

    pub fn login(home: &Path, executable: &Path) -> Result<Self> {
        match executable.file_name().and_then(|name| name.to_str()) {
            Some("zsh") => Self::zsh(home),
            Some("bash") => Ok(Self {
                startup: bash_login_file(home)?,
            }),
            _ => anyhow::bail!(
                "Automatic PATH setup supports zsh and Bash, not {}.",
                executable.display()
            ),
        }
    }

    fn zsh(home: &Path) -> Result<Self> {
        let root = env::var_os("ZDOTDIR")
            .filter(|value| !value.is_empty())
            .map(|value| paths::absolute(home, &env::current_dir()?, Path::new(&value)))
            .transpose()?
            .unwrap_or_else(|| home.to_path_buf());
        Ok(Self {
            startup: root.join(".zshrc"),
        })
    }

    fn detect(home: &Path, search_ancestors: bool) -> Result<Option<Self>> {
        let Some(pid) = rustix::process::getppid() else {
            return Ok(None);
        };
        let mut pid = pid.as_raw_nonzero().get();
        while pid > 1 {
            let info = read_process_info(pid)?;
            let executable = Path::new(info.comm.trim_start_matches('-'));

            match executable.file_name().and_then(|name| name.to_str()) {
                Some("zsh") => return Ok(Some(Self::zsh(home)?)),
                Some("bash") => {
                    let startup = if info.is_login_bash()? {
                        bash_login_file(home)?
                    } else {
                        home.join(".bashrc")
                    };
                    return Ok(Some(Self { startup }));
                }
                _ => {}
            }
            if !search_ancestors {
                break;
            }
            pid = info.ppid()?;
        }
        Ok(None)
    }

    pub fn path_change(&self, home: &Path, bin: &str) -> Result<Option<Change>> {
        startup_change(
            self.startup_image(home)?,
            "gh launcher",
            &launcher_block(bin, "gh", "gh launcher"),
            None,
        )
        .with_context(|| format!("Review {}", self.startup.display()))
    }

    pub fn gpm_path_change(&self, home: &Path) -> Result<Option<Change>> {
        let legacy_bin = home.join(LEGACY_GPM_LAUNCHER_DIR);
        let legacy = launcher_block(paths::text(&legacy_bin)?, "gpm", "gpm selection");

        let block = format!(
            r#"# >>> GitProfileManager: {GPM_LABEL} >>>
case ":${{PATH-}}:" in
    *":$HOME/{bin}:"*) ;;
    *) export PATH="$HOME/{bin}${{PATH:+:$PATH}}" ;;
esac
# <<< GitProfileManager: {GPM_LABEL} <<<
"#,
            bin = paths::USER_BIN
        );
        startup_change(
            self.startup_image(home)?,
            GPM_LABEL,
            &block,
            Some((LEGACY_GPM_MARKER, &legacy)),
        )
        .with_context(|| format!("Review {}", self.startup.display()))
    }

    fn startup_image(&self, home: &Path) -> Result<Image> {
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
        Ok(before)
    }
}

struct ProcessInfo {
    pid: i32,
    comm: String,
    #[cfg(target_os = "linux")]
    ppid: i32,
    #[cfg(not(target_os = "linux"))]
    ps_exe: PathBuf,
}

impl ProcessInfo {
    fn is_login_bash(&self) -> Result<bool> {
        #[cfg(target_os = "linux")]
        {
            let bytes = fs::read(format!("/proc/{}/cmdline", self.pid))
                .with_context(|| format!("Read /proc/{}/cmdline", self.pid))?;
            let args = parse_proc_cmdline(&bytes);
            Ok(is_login_shell_iter(args.iter().map(String::as_str)))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let command = run_ps(&self.ps_exe, self.pid, "command=")?;
            Ok(is_login_shell(&command))
        }
    }

    fn ppid(&self) -> Result<i32> {
        #[cfg(target_os = "linux")]
        {
            Ok(self.ppid)
        }
        #[cfg(not(target_os = "linux"))]
        {
            run_ps(&self.ps_exe, self.pid, "ppid=")?
                .parse()
                .context("Read the parent shell process ID")
        }
    }
}

#[cfg(target_os = "linux")]
fn read_process_info(pid: i32) -> Result<ProcessInfo> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))
        .with_context(|| format!("Read /proc/{pid}/stat"))?;
    let (comm, ppid) = parse_proc_stat(&stat)?;
    Ok(ProcessInfo { pid, comm, ppid })
}

#[cfg(not(target_os = "linux"))]
fn ps_executable() -> Result<PathBuf> {
    for candidate in ["/bin/ps", "/usr/bin/ps"] {
        let path = Path::new(candidate);
        if process::is_executable(path) {
            return Ok(path.to_path_buf());
        }
    }
    process::available("ps")
}

#[cfg(not(target_os = "linux"))]
fn run_ps(ps_exe: &Path, pid: i32, field: &str) -> Result<String> {
    let id = pid.to_string();
    let result = process::checked(
        Command::new(ps_exe).args(["-p", &id, "-o", field]),
        "identify the current shell",
    )?;
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}

#[cfg(not(target_os = "linux"))]
fn read_process_info(pid: i32) -> Result<ProcessInfo> {
    let ps_exe = ps_executable()?;
    let comm = run_ps(&ps_exe, pid, "comm=")?;
    Ok(ProcessInfo { pid, comm, ps_exe })
}

#[cfg(any(test, target_os = "linux"))]
fn parse_proc_stat(stat: &str) -> Result<(String, i32)> {
    let open = stat.find('(').context("Parse process status")?;
    let close = stat.rfind(')').context("Parse process status")?;
    ensure!(open < close, "Parse process status");
    let comm = stat[open + 1..close].to_owned();
    let ppid = stat[close + 1..]
        .split_whitespace()
        .nth(1)
        .context("Read the parent shell process ID")?
        .parse()
        .context("Read the parent shell process ID")?;
    Ok((comm, ppid))
}

#[cfg(any(test, target_os = "linux"))]
fn parse_proc_cmdline(bytes: &[u8]) -> Vec<String> {
    let bytes = bytes.strip_suffix(b"\0").unwrap_or(bytes);
    if bytes.is_empty() {
        return Vec::new();
    }
    bytes
        .split(|byte| *byte == 0)
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

fn is_login_shell_iter<'a>(mut args: impl Iterator<Item = &'a str>) -> bool {
    args.next().is_some_and(|argv0| argv0.starts_with('-'))
        || args.any(|arg| {
            arg == "--login"
                || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('l'))
        })
}

#[cfg(any(test, not(target_os = "linux")))]
fn is_login_shell(command: &str) -> bool {
    is_login_shell_iter(command.split_whitespace())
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

fn launcher_block(bin: &str, tool: &str, label: &str) -> String {
    let directory = process::shell_word(bin);
    let launcher = process::shell_word(&format!("{bin}/{tool}"));
    format!(
        "# >>> GitProfileManager: {label} >>>\nif [ -x {launcher} ] && [ \"${{PATH%%:*}}\" != {directory} ]; then\n    export PATH={directory}${{PATH:+\":$PATH\"}}\nfi\n# <<< GitProfileManager: {label} <<<\n"
    )
}

fn startup_change(
    before: Image,
    label: &str,
    block: &str,
    legacy: Option<(&str, &str)>,
) -> Result<Option<Change>> {
    let (mode, original) = match &before {
        Image::Missing => (0o600, &[][..]),
        Image::File { mode, bytes } => (*mode, bytes.as_slice()),
        Image::Directory { .. } => anyhow::bail!("The shell startup path is a directory."),
    };
    let contains_marker = |bytes: &[u8], marker: &str| {
        bytes
            .split(|byte| *byte == b'\n')
            .any(|line| line == marker.as_bytes())
    };
    let mut bytes = original.to_vec();
    if let Some((marker, old)) = legacy
        && contains_marker(&bytes, marker)
    {
        let at = bytes
            .windows(old.len())
            .position(|window| window == old.as_bytes())
            .context("The old GitProfileManager gpm selection block was edited. Remove it manually before enabling this PATH update.")?;
        bytes.drain(at..at + old.len());
        ensure!(
            !contains_marker(&bytes, marker),
            "More than one old GitProfileManager gpm selection block was found."
        );
    }
    let marker = format!("# >>> GitProfileManager: {label} >>>");
    if contains_marker(&bytes, &marker) {
        ensure!(
            bytes
                .windows(block.len())
                .any(|window| window == block.as_bytes()),
            "An existing GitProfileManager PATH block differs. Remove it manually before enabling this launcher."
        );
    } else {
        if !bytes.is_empty() {
            if !bytes.ends_with(b"\n") {
                bytes.push(b'\n');
            }
            bytes.push(b'\n');
        }
        bytes.extend(block.as_bytes());
    }
    if bytes == original {
        return Ok(None);
    }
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

    #[test]
    fn user_bin_is_added_once_and_existing_path_order_is_preserved() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let home = sandbox.path().canonicalize()?;
        let shell = InteractiveShell {
            startup: home.join(".zshrc"),
        };
        let change = shell
            .gpm_path_change(&home)?
            .context("expected a PATH edit")?;
        super::super::files::apply(&shell.startup, &change)?;
        assert!(shell.gpm_path_change(&home)?.is_none());
        let bin = home.join(paths::USER_BIN);
        let present = format!("/usr/bin:{}:/bin", bin.display());
        for (input, expected) in [
            ("/usr/bin:/bin", format!("{}:/usr/bin:/bin", bin.display())),
            (present.as_str(), present.clone()),
        ] {
            let output = Command::new("/bin/sh")
                .args(["-c", ". \"$1\" && . \"$1\" && printf '%s' \"$PATH\"", "sh"])
                .arg(&shell.startup)
                .env_clear()
                .env("HOME", &home)
                .env("PATH", input)
                .output()?;
            assert!(output.status.success(), "{:?}", output.stderr);
            assert_eq!(String::from_utf8(output.stdout)?, expected);
        }
        Ok(())
    }

    #[test]
    fn replaces_only_an_unmodified_legacy_gpm_block() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let home = sandbox.path().canonicalize()?;
        let shell = InteractiveShell {
            startup: home.join(".zshrc"),
        };
        let legacy = launcher_block(
            paths::text(&home.join(LEGACY_GPM_LAUNCHER_DIR))?,
            "gpm",
            "gpm selection",
        );
        let gh = launcher_block("/other/bin", "gh", "gh launcher");
        fs::write(&shell.startup, format!("{legacy}{gh}"))?;
        let change = shell
            .gpm_path_change(&home)?
            .context("expected migration")?;
        super::super::files::apply(&shell.startup, &change)?;
        let result = fs::read_to_string(&shell.startup)?;
        assert!(!result.contains(LEGACY_GPM_MARKER));
        assert!(result.starts_with(&gh));
        assert!(result.contains("case \":${PATH-}:\" in"));

        fs::write(&shell.startup, format!("{LEGACY_GPM_MARKER}\n# modified\n"))?;
        assert!(shell.gpm_path_change(&home).is_err());
        Ok(())
    }

    #[test]
    fn parses_linux_proc_stat_and_cmdline() -> Result<()> {
        let (comm, ppid) = parse_proc_stat("42 (my (odd) proc) S 17 42 42 0 -1")?;
        assert_eq!(comm, "my (odd) proc");
        assert_eq!(ppid, 17);
        assert!(parse_proc_stat("42 missing parens").is_err());

        let login_args = parse_proc_cmdline(b"-bash\0");
        assert_eq!(login_args, vec!["-bash"]);
        assert!(is_login_shell_iter(login_args.iter().map(String::as_str)));

        let flag_args = parse_proc_cmdline(b"/bin/bash\0-lc\0echo hi\0");
        assert!(is_login_shell_iter(flag_args.iter().map(String::as_str)));

        let interactive_args = parse_proc_cmdline(b"/bin/bash\0-i\0");
        assert!(!is_login_shell_iter(
            interactive_args.iter().map(String::as_str)
        ));
        assert!(parse_proc_cmdline(b"").is_empty());
        Ok(())
    }
}
