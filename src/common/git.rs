use std::{
    collections::BTreeMap,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};

use super::{paths, process};

pub struct Git {
    exe: std::path::PathBuf,
}

type ConfigEntries = Vec<(Vec<u8>, Vec<u8>)>;

pub type GitSettings = std::collections::BTreeMap<String, Vec<Option<String>>>;

pub type ConfigRecords = Vec<(Vec<u8>, Option<Vec<u8>>)>;

pub struct CredentialSetting {
    pub origin: String,
    pub username: bool,
    pub value: String,
}

impl Git {
    pub fn find() -> Result<Self> {
        Ok(Self {
            exe: process::available("git")?,
        })
    }

    pub fn command(&self, directory: Option<&Path>) -> Command {
        let mut command = process::command(&self.exe);
        if let Some(directory) = directory {
            command.arg("-C").arg(directory);
        }
        command
    }

    pub fn config(&self, directory: Option<&Path>, args: &[&str]) -> Result<Option<String>> {
        let output = process::quiet(
            self.command(directory).arg("config").args(args),
            "git config",
        )?;

        match output.status.code() {
            Some(0) => Ok(Some(
                String::from_utf8(output.stdout)?.trim_end().to_owned(),
            )),

            Some(1)
                if args
                    .iter()
                    .any(|arg| matches!(*arg, "--get" | "--get-urlmatch")) =>
            {
                Ok(None)
            }
            _ => anyhow::bail!(
                "Git could not read the effective configuration ({})",
                output.status
            ),
        }
    }

    pub fn origin(&self, directory: &Path) -> Result<Option<String>> {
        if self
            .config(Some(directory), &["--get", "remote.origin.url"])?
            .is_none()
        {
            return Ok(None);
        }
        let output = process::checked(
            self.command(Some(directory))
                .args(["remote", "get-url", "origin"]),
            "resolve the origin URL",
        )?;
        Ok(Some(single_line(output.stdout, "remote URL")?))
    }

    pub fn credentials(&self, directory: &Path, url: &str) -> Result<Vec<CredentialSetting>> {
        self.read_credentials(directory, url, None)
    }

    pub fn profile_credentials(
        &self,
        directory: &Path,
        url: &str,
        file: &Path,
    ) -> Result<Vec<CredentialSetting>> {
        self.read_credentials(directory, url, Some(file))
    }

    fn read_credentials(
        &self,
        directory: &Path,
        url: &str,
        file: Option<&Path>,
    ) -> Result<Vec<CredentialSetting>> {
        let mut command = self.command(Some(directory));
        command.arg("config");
        if let Some(file) = file {
            command.arg("--file").arg(file);
        }
        let output = process::quiet(
            command.args([
                "--includes",
                "--null",
                "--show-origin",
                "--get-regexp",
                r"^credential\.(.*\.)?(helper|username)$",
            ]),
            "read Git credential settings",
        )?;
        if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
            return Ok(Vec::new());
        }
        ensure!(
            output.status.success(),
            "Git credential settings are unreadable."
        );
        let records = output
            .stdout
            .strip_suffix(b"\0")
            .context("Incomplete credential settings")?;
        let mut records = records.split(|byte| *byte == 0);
        let mut settings = Vec::new();
        let mut scopes = BTreeMap::new();
        while let Some(origin) = records.next() {
            let record = records.next().context("Incomplete credential setting")?;
            let record = std::str::from_utf8(record)
                .ok()
                .context("Invalid credential setting")?;
            let (key, value) = record.split_once('\n').unwrap_or((record, ""));
            let key = key
                .strip_prefix("credential.")
                .context("Invalid credential setting")?;
            let (scope, key) = key
                .rsplit_once('.')
                .map_or((None, key), |(scope, key)| (Some(scope), key));
            if let Some(scope) = scope {
                let applies = match scopes.get(scope) {
                    Some(applies) => *applies,
                    None => {
                        let applies = self.credential_scope_matches(scope, url)?;
                        scopes.insert(scope, applies);
                        applies
                    }
                };
                if !applies {
                    continue;
                }
            }
            ensure!(
                record.contains('\n'),
                "Git credential setting has no value."
            );
            settings.push(CredentialSetting {
                origin: String::from_utf8_lossy(origin).into_owned(),
                username: key == "username",
                value: value.to_owned(),
            });
        }
        Ok(settings)
    }

    fn credential_scope_matches(&self, scope: &str, url: &str) -> Result<bool> {
        // Ask Git about one scope at a time: --get-urlmatch on live config would discard other matching helpers.
        ensure!(
            !scope.chars().any(char::is_control) && scope.len() < 4_096,
            "Unsupported credential scope."
        );
        let mut child = self
            .command(None)
            .args([
                "config",
                "--file",
                "-",
                "--no-includes",
                "--get-urlmatch",
                "credential.helper",
                url,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("Start Git credential scope check")?;
        let write = child
            .stdin
            .take()
            .context("Missing Git configuration input")?
            .write_all(format!("[credential {}]\n\thelper = matched\n", quote(scope)).as_bytes());
        let output = child
            .wait_with_output()
            .context("Wait for Git credential scope check")?;
        write.context("Supply Git credential scope")?;
        match output.status.code() {
            Some(0) if output.stdout == b"matched\n" => Ok(true),
            Some(1) if output.stderr.is_empty() => Ok(false),
            _ => anyhow::bail!("Git could not evaluate a credential URL scope."),
        }
    }

    pub fn has_gitdir_include(&self, file: &Path) -> Result<bool> {
        Ok(self.direct_entries(file)?.iter().any(|(key, _)| {
            key.ends_with(b".path")
                && (key.starts_with(b"includeif.gitdir:")
                    || key.starts_with(b"includeif.gitdir/i:"))
        }))
    }

    pub fn direct_entries(&self, file: &Path) -> Result<ConfigEntries> {
        Ok(self
            .direct_records(file)?
            .into_iter()
            .map(|(key, value)| (key, value.unwrap_or_default()))
            .collect())
    }

    fn direct_records(&self, file: &Path) -> Result<ConfigRecords> {
        let output = process::checked(
            self.command(None)
                .args(["config", "--file"])
                .arg(file)
                .args(["--no-includes", "--list", "-z"]),
            "inspect direct Git configuration includes",
        )
        .with_context(|| format!("Inspect {}", file.display()))?;

        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
            .map(
                |record| match record.iter().position(|byte| *byte == b'\n') {
                    Some(index) => (record[..index].to_vec(), Some(record[index + 1..].to_vec())),
                    None => (record.to_vec(), None),
                },
            )
            .collect())
    }

    pub fn records_from_bytes(&self, bytes: &[u8]) -> Result<ConfigRecords> {
        self.direct_records(config_snapshot(bytes)?.path())
    }

    pub fn entries_from_bytes(&self, bytes: &[u8]) -> Result<ConfigEntries> {
        self.direct_entries(config_snapshot(bytes)?.path())
    }

    pub fn repository(&self, directory: &Path) -> Result<std::path::PathBuf> {
        let output = process::checked(
            self.command(Some(directory)).args([
                "rev-parse",
                "--path-format=absolute",
                "--git-dir",
            ]),
            "resolve Git directory",
        )?;
        Ok(Path::new(single_line(output.stdout, "Git directory")?.as_str()).to_path_buf())
    }
}

pub fn config_snapshot(bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut file =
        tempfile::NamedTempFile::new().context("Open private Git config scratch file")?;
    file.write_all(bytes)
        .context("Stage Git config for inspection")?;
    Ok(file)
}

pub fn single_line(bytes: Vec<u8>, description: &str) -> Result<String> {
    let value =
        String::from_utf8(bytes).with_context(|| format!("{description} is not valid UTF-8"))?;
    let value = value
        .strip_suffix('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s))
        .unwrap_or(&value);
    ensure!(
        !value.is_empty() && !value.chars().any(char::is_control),
        "Invalid {description}"
    );
    Ok(value.to_owned())
}

pub fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn render_settings(settings: &GitSettings) -> Result<String> {
    use std::fmt::Write as _;

    let mut config = String::new();
    for (key, values) in settings {
        let (section, rest) = key.split_once('.').context("Invalid Git setting key.")?;
        let (subsection, name) = rest
            .rsplit_once('.')
            .map_or((None, rest), |(sub, name)| (Some(sub), name));
        let valid = |part: &str| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        ensure!(valid(section) && valid(name), "Invalid Git setting key.");
        if values.is_empty() {
            continue;
        }
        if let Some(subsection) = subsection {
            ensure!(
                !subsection.chars().any(char::is_control),
                "Invalid Git setting subsection."
            );
            writeln!(config, "[{section} {}]", quote(subsection))?;
        } else {
            writeln!(config, "[{section}]")?;
        }
        for value in values {
            write!(config, "\t{name}")?;
            if let Some(value) = value {
                ensure!(
                    !value
                        .chars()
                        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t' | '\x08')),
                    "Invalid Git setting value."
                );
                let value = quote(value)
                    .replace('\n', "\\n")
                    .replace('\t', "\\t")
                    .replace('\x08', "\\b");
                write!(config, " = {value}")?;
            }
            config.push('\n');
        }
    }
    Ok(config)
}

pub fn include(path: &Path) -> Result<String> {
    Ok(format!(
        "[include]\n\tpath = {}\n",
        quote(paths::text(path)?)
    ))
}

pub fn conditional(root: &Path, path: &Path) -> Result<String> {
    let root = paths::text(root)?;
    let pattern = root
        .chars()
        .flat_map(|ch| {
            if matches!(ch, '\\' | '*' | '?' | '[' | ']') {
                [Some('\\'), Some(ch)]
            } else {
                [Some(ch), None]
            }
        })
        .flatten()
        .collect::<String>();
    let key = format!("gitdir:{pattern}/");
    Ok(format!(
        "[includeIf {}]\n\tpath = {}\n",
        quote(&key),
        quote(paths::text(path)?)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_line_strips_lf_and_crlf_only() -> Result<()> {
        assert_eq!(single_line(b"https://example.com\n".to_vec(), "url")?, "https://example.com");
        assert_eq!(
            single_line(b"https://example.com\r\n".to_vec(), "url")?,
            "https://example.com"
        );
        assert_eq!(single_line(b"plain".to_vec(), "url")?, "plain");
        assert!(single_line(b"\r\n".to_vec(), "url").is_err());
        assert!(single_line(b"bare-cr\r".to_vec(), "url").is_err());
        assert!(single_line(b"two\nlines\n".to_vec(), "url").is_err());
        Ok(())
    }
}
