use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};

use crate::{
    common::{
        files,
        git::{Git, single_line},
        paths::Paths,
        process,
        terminal::Tone,
    },
    profiles::{Profiles, https_host},
    ui::Ui,
};

pub struct Approved {
    repository: Repository,
    remote_refs: BTreeMap<String, String>,
}

#[derive(PartialEq, Eq)]
struct Repository {
    path: PathBuf,
    device: u64,
    inode: u64,
    remote: String,
    refs: BTreeMap<String, String>,
}

pub fn review(
    ui: &mut Ui,
    paths: &Paths,
    profiles: &Profiles,
    name: &str,
) -> Result<Vec<Approved>> {
    let title = "Remove / Optional repository cleanup";
    let git = Git::find()?;
    let mut repositories = Vec::new();
    let mut seen = BTreeSet::new();
    loop {
        let Some(location) = ui.input(
            title,
            &format!(
                "Exact repository path ({} selected; blank to finish)",
                repositories.len()
            ),
            "",
            |_| Ok(()),
        )?
        else {
            return Ok(Vec::new());
        };
        if location.is_empty() {
            break;
        }
        let path = paths.user_path(Path::new(&location))?;
        files::require_regular_ancestors(&path)?;
        let path = path.canonicalize().context("Resolve selected repository")?;
        ensure!(
            seen.insert(path.clone()),
            "Repository is already selected: {}",
            path.display()
        );

        let gitdir = repo_path(&git, &path, "--git-dir")?;
        ensure!(
            profiles
                .matching(&gitdir)
                .is_some_and(|(owner, _, _)| owner == name)
                && !profiles
                    .routes()
                    .any(|(owner, root, _)| owner != name && root.starts_with(&path))
                && !seen
                    .iter()
                    .any(|other| other != &path
                        && (path.starts_with(other) || other.starts_with(&path))),
            "The repository is outside this profile, overlaps another profile, or overlaps another selection."
        );
        repositories.push(Repository::inspect(&git, &path)?);
    }
    if repositories.is_empty() {
        return Ok(Vec::new());
    }
    let trash_label = if cfg!(target_os = "macos") {
        "macOS Trash"
    } else {
        "Trash"
    };
    let mut lines = vec![format!(
        "Repository cleanup proposal ({trash_label}, not permanent deletion):"
    )];
    lines.extend(
        repositories
            .iter()
            .map(|repo| format!("  {}", repo.path.display())),
    );
    if !ui.review(
        title,
        &lines,
        "Verify the listed repository refs online?",
        "Verify remote refs",
    )? {
        return Ok(Vec::new());
    }
    let mut approved = Vec::new();
    for repository in repositories {
        let remote_refs = remote_refs(&git, &repository.path)?;
        repository.verify_refs(&remote_refs)?;
        approved.push(Approved {
            repository,
            remote_refs,
        });
    }
    let expected = format!("TRASH {name}");
    let answer = ui.input(
        title,
        &format!("Type `{expected}` to confirm the listed paths (blank keeps them)"),
        "",
        |_| Ok(()),
    )?;
    if answer.as_deref() != Some(&expected) {
        ui.report(
            title,
            &["Repository cleanup not confirmed; all repositories will be kept.".into()],
            &[],
        )?;
        return Ok(Vec::new());
    }
    ensure_trash_available()?;
    Ok(approved)
}

pub fn trash_approved(approved: &[Approved]) -> Result<()> {
    if approved.is_empty() {
        return Ok(());
    }
    let git = Git::find()?;
    #[cfg(target_os = "macos")]
    let osascript = process::available("osascript")?;
    #[cfg(not(target_os = "macos"))]
    let (trash, owner) = current_xdg_trash_target()?;
    for entry in approved {
        entry.recheck(&git)?;
    }
    for entry in approved {
        entry.recheck(&git)?;
        #[cfg(target_os = "macos")]
        process::checked(
            process::command(&osascript)
                .args(["-l", "JavaScript", "-e", TRASH_SCRIPT, "--"])
                .arg(&entry.repository.path),
            "move repository to macOS Trash",
        )
        .with_context(|| {
            format!(
                "Repository was not moved to Trash: {}",
                entry.repository.path.display()
            )
        })?;
        #[cfg(not(target_os = "macos"))]
        move_to_xdg_trash(&entry.repository.path, &trash, owner).with_context(|| {
            format!(
                "Repository was not moved to Trash: {}",
                entry.repository.path.display()
            )
        })?;

        println!(
            "{} {}",
            Tone::Success.stdout("Moved to Trash:"),
            entry.repository.path.display()
        );
    }
    Ok(())
}

fn ensure_trash_available() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        process::available("osascript")?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        current_xdg_trash_target()?;
        Ok(())
    }
}

impl Approved {
    fn recheck(&self, git: &Git) -> Result<()> {
        let current = Repository::inspect(git, &self.repository.path)?;
        ensure!(
            current == self.repository,
            "Repository changed since confirmation: {}",
            current.path.display()
        );
        current.verify_refs(&self.remote_refs)
    }
}

impl Repository {
    fn inspect(git: &Git, path: &Path) -> Result<Self> {
        files::require_regular_ancestors(path)?;
        let metadata = fs::symlink_metadata(path)?;
        let dot_git = path.join(".git");
        ensure!(
            metadata.is_dir()
                && fs::symlink_metadata(&dot_git).is_ok_and(|entry| entry.is_dir())
                && repo_path(git, path, "--git-dir")? == dot_git
                && repo_path(git, path, "--git-common-dir")? == dot_git
                && repo_path(git, path, "--show-toplevel")? == path,
            "Not a standalone Git checkout: {}",
            path.display()
        );
        let worktrees = output(
            git,
            path,
            &["worktree", "list", "--porcelain"],
            "verify Git worktrees",
        )?;
        ensure!(
            worktrees
                .split(|byte| *byte == b'\n')
                .filter(|line| line.starts_with(b"worktree "))
                .count()
                == 1,
            "Linked worktrees are not eligible for cleanup."
        );
        let status = output(
            git,
            path,
            &[
                "-c",
                "core.fsmonitor=false",
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignored=matching",
                "--ignore-submodules=none",
            ],
            "check repository for local or ignored files",
        )?;
        ensure!(
            status.is_empty(),
            "Repository has local, untracked, or ignored files: {}",
            path.display()
        );
        let index = output(
            git,
            path,
            &["ls-files", "--stage", "-z"],
            "inspect repository index",
        )?;
        ensure!(
            !index
                .split(|byte| *byte == 0)
                .any(|line| line.starts_with(b"160000 ")),
            "Repositories with submodules are not eligible for cleanup."
        );
        reject_nested_repositories(path)?;
        let head = single_line(
            output(
                git,
                path,
                &["symbolic-ref", "HEAD"],
                "verify repository branch",
            )?,
            "HEAD",
        )?;
        ensure!(
            head.starts_with("refs/heads/"),
            "Detached HEAD is not eligible for cleanup."
        );
        let origin = single_line(
            output(git, path, &["remote"], "inspect repository remotes")?,
            "remote list",
        )?;
        ensure!(
            origin == "origin",
            "Cleanup requires a single HTTPS remote named origin."
        );
        let remote = single_line(
            output(
                git,
                path,
                &["remote", "get-url", "origin"],
                "inspect HTTPS remote",
            )?,
            "remote URL",
        )?;
        https_host(&remote)
            .context("Repository cleanup requires a credential-free HTTPS origin URL")?;
        let refs = parse_refs(output(
            git,
            path,
            &["for-each-ref", "--format=%(objectname) %(refname)"],
            "inspect local references",
        )?)?;
        ensure!(
            refs.contains_key(&head),
            "The checked-out branch has no committed remote counterpart."
        );
        let unreferenced = output(
            git,
            path,
            &["fsck", "--unreachable", "--no-reflogs"],
            "check repository for unreachable work",
        )?;
        ensure!(
            unreferenced.is_empty(),
            "The repository has objects not reachable from a tracked ref."
        );
        Ok(Self {
            path: path.into(),
            device: metadata.dev(),
            inode: metadata.ino(),
            remote,
            refs,
        })
    }

    fn verify_refs(&self, remote: &BTreeMap<String, String>) -> Result<()> {
        for (reference, id) in &self.refs {
            let verified = reference.strip_prefix("refs/remotes/origin/").map_or_else(
                || {
                    (reference.starts_with("refs/heads/") || reference.starts_with("refs/tags/"))
                        && remote.get(reference) == Some(id)
                },
                |branch| {
                    if branch == "HEAD" {
                        remote
                            .iter()
                            .any(|(name, hash)| name.starts_with("refs/heads/") && hash == id)
                    } else {
                        remote.get(&format!("refs/heads/{branch}")) == Some(id)
                    }
                },
            );
            ensure!(
                verified,
                "A local ref was not verified on origin: {reference:?}"
            );
        }
        Ok(())
    }
}

fn repo_path(git: &Git, path: &Path, key: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(single_line(
        output(
            git,
            path,
            &["rev-parse", "--path-format=absolute", key],
            "verify repository layout",
        )?,
        "repository path",
    )?))
}

fn reject_nested_repositories(path: &Path) -> Result<()> {
    let mut directories = vec![path.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_name() == ".git" {
                ensure!(
                    directory == path,
                    "A nested repository is not eligible for cleanup."
                );
                continue;
            }
            if entry.file_type()?.is_dir() {
                directories.push(entry.path());
            }
        }
    }
    Ok(())
}

fn git_command(git: &Git, path: &Path) -> Command {
    let mut command = git.command(Some(path));
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
    ] {
        command.env_remove(variable);
    }
    command
}

fn output(git: &Git, path: &Path, args: &[&str], action: &str) -> Result<Vec<u8>> {
    Ok(process::checked(git_command(git, path).args(args), action)?.stdout)
}

fn remote_refs(git: &Git, path: &Path) -> Result<BTreeMap<String, String>> {
    parse_refs(
        process::checked(
            git_command(git, path)
                .env("GIT_ALLOW_PROTOCOL", "https")
                .env("GIT_TERMINAL_PROMPT", "0")
                .args(["ls-remote", "--refs", "origin"]),
            "verify references on HTTPS origin",
        )?
        .stdout,
    )
}

fn parse_refs(bytes: Vec<u8>) -> Result<BTreeMap<String, String>> {
    String::from_utf8(bytes)?
        .lines()
        .map(|line| {
            let (id, name) = line
                .split_once([' ', '\t'])
                .context("Unexpected Git ref output")?;
            ensure!(
                matches!(id.len(), 40 | 64)
                    && id.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && name.starts_with("refs/")
                    && !name.chars().any(|ch| ch.is_control() || ch.is_whitespace()),
                "Invalid Git ref output"
            );
            Ok((name.into(), id.into()))
        })
        .collect()
}

#[cfg(target_os = "macos")]
const TRASH_SCRIPT: &str = r#"
ObjC.import('Foundation');
function run(argv) {
  const url = $.NSURL.fileURLWithPath(argv[0]);
  const result = Ref();
  const error = Ref();
  if (!$.NSFileManager.defaultManager.trashItemAtURLResultingItemURLError(url, result, error)) {
    throw Error('macOS refused to move this repository to Trash');
  }
}
"#;

#[cfg(not(target_os = "macos"))]
fn current_xdg_trash_target() -> Result<(PathBuf, u32)> {
    let home = crate::common::paths::home_dir()?;
    let owner = fs::metadata(&home)?.uid();
    let trash = xdg_trash_dir(&home, std::env::var_os("XDG_DATA_HOME").as_deref());
    Ok((trash, owner))
}

#[cfg(any(test, not(target_os = "macos")))]
fn xdg_trash_dir(home: &Path, xdg_data_home: Option<&std::ffi::OsStr>) -> PathBuf {
    xdg_data_home
        .filter(|value| !value.is_empty())
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .map_or_else(
            || home.join(".local/share/Trash"),
            |path| path.join("Trash"),
        )
}

#[cfg(not(target_os = "macos"))]
fn ensure_trash_dir(trash: &Path, owner: u32) -> Result<(PathBuf, PathBuf)> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    let files_dir = trash.join("files");
    let info_dir = trash.join("info");
    for dir in [trash, &files_dir, &info_dir] {
        files::require_regular_ancestors(dir)?;
        if !dir.exists() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder
                .create(dir)
                .with_context(|| format!("Create Trash directory {}", dir.display()))?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                .with_context(|| format!("Set permissions on {}", dir.display()))?;
            files::sync_parent(dir)?;
        }
        let meta = fs::symlink_metadata(dir)
            .with_context(|| format!("Inspect Trash directory {}", dir.display()))?;
        ensure!(
            meta.is_dir() && meta.uid() == owner && meta.permissions().mode() & 0o022 == 0,
            "Trash directory must be owned by you and not writable by others: {}",
            dir.display()
        );
    }
    Ok((files_dir, info_dir))
}

#[cfg(not(target_os = "macos"))]
fn move_to_xdg_trash(path: &Path, trash: &Path, owner: u32) -> Result<()> {
    use std::{
        io::{ErrorKind, Write},
        os::unix::fs::OpenOptionsExt,
        time::{SystemTime, UNIX_EPOCH},
    };

    use rustix::fs::{CWD, RenameFlags, renameat_with};

    let base = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("Repository path has no valid UTF-8 name")?;
    ensure!(
        !base.is_empty() && base != "." && base != "..",
        "Repository path has an unsupported directory name: {}",
        path.display()
    );
    let (files_dir, info_dir) = ensure_trash_dir(trash, owner)?;
    let repo_meta = fs::symlink_metadata(path)?;
    let files_meta = fs::symlink_metadata(&files_dir)?;
    ensure!(
        repo_meta.dev() == files_meta.dev(),
        "Repository is on a different filesystem from Trash ({}).",
        trash.display()
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let info_bytes = format_trash_info(path, now)?.into_bytes();

    for attempt in 1..=10_000u32 {
        let candidate = if attempt == 1 {
            base.to_owned()
        } else {
            format!("{base}.{attempt}")
        };
        let dest_file = files_dir.join(&candidate);
        let info_path = info_dir.join(format!("{candidate}.trashinfo"));
        match dest_file.symlink_metadata() {
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Inspect Trash target {}", dest_file.display()));
            }
        }
        let mut info_file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&info_path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Create Trash metadata {}", info_path.display()));
            }
        };
        if let Err(error) = info_file
            .write_all(&info_bytes)
            .and_then(|()| info_file.sync_all())
        {
            let _ = fs::remove_file(&info_path);
            return Err(error)
                .with_context(|| format!("Write Trash metadata {}", info_path.display()));
        }
        drop(info_file);
        match renameat_with(CWD, path, CWD, &dest_file, RenameFlags::NOREPLACE) {
            Ok(()) => {
                files::sync_parent(&dest_file)?;
                files::sync_parent(&info_path)?;
                files::sync_parent(path)?;
                return Ok(());
            }
            Err(rustix::io::Errno::EXIST) => {
                let _ = fs::remove_file(&info_path);
                continue;
            }
            Err(error) => {
                let _ = fs::remove_file(&info_path);
                return Err(error)
                    .with_context(|| format!("Move {} into {}", path.display(), dest_file.display()));
            }
        }
    }
    anyhow::bail!("Could not find a free name in Trash for {}", path.display());
}

#[cfg(any(test, not(target_os = "macos")))]
fn format_trash_info(path: &Path, unix_seconds: u64) -> Result<String> {
    let raw = crate::common::paths::text(path)?;
    let encoded = percent_encode_path(raw);
    let timestamp = format_utc_timestamp(unix_seconds);
    Ok(format!(
        "[Trash Info]\nPath={encoded}\nDeletionDate={timestamp}\n"
    ))
}

#[cfg(any(test, not(target_os = "macos")))]
fn percent_encode_path(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(path.len());
    for &byte in path.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

#[cfg(any(test, not(target_os = "macos")))]
fn format_utc_timestamp(unix_seconds: u64) -> String {
    // Howard Hinnant's civil_from_days algorithm (UTC).
    let days = (unix_seconds / 86_400) as i64;
    let secs_of_day = unix_seconds % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_trash_helpers_follow_freedesktop_spec() -> Result<()> {
        use std::ffi::OsStr;

        let home = Path::new("/home/alice");
        assert_eq!(xdg_trash_dir(home, None), home.join(".local/share/Trash"));
        assert_eq!(
            xdg_trash_dir(home, Some(OsStr::new(""))),
            home.join(".local/share/Trash")
        );
        assert_eq!(
            xdg_trash_dir(home, Some(OsStr::new("relative"))),
            home.join(".local/share/Trash")
        );
        assert_eq!(
            xdg_trash_dir(home, Some(OsStr::new("/mnt/data/share"))),
            PathBuf::from("/mnt/data/share/Trash")
        );
        assert_eq!(format_utc_timestamp(0), "1970-01-01T00:00:00");
        assert_eq!(format_utc_timestamp(1_709_164_800), "2024-02-29T00:00:00");
        assert_eq!(
            format_trash_info(Path::new("/home/alice/my repo%1"), 0)?,
            "[Trash Info]\nPath=/home/alice/my%20repo%251\nDeletionDate=1970-01-01T00:00:00\n"
        );
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn moves_directories_to_xdg_trash_with_collision_suffix() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let home = sandbox.path().canonicalize()?;
        let owner = fs::metadata(&home)?.uid();
        let trash = xdg_trash_dir(&home, None);
        let first = home.join("a/demo");
        let second = home.join("b/demo");
        fs::create_dir_all(&first)?;
        fs::create_dir_all(&second)?;
        fs::write(first.join("marker"), "one")?;
        fs::write(second.join("marker"), "two")?;

        move_to_xdg_trash(&first, &trash, owner)?;
        move_to_xdg_trash(&second, &trash, owner)?;

        assert!(!first.exists() && !second.exists());
        assert_eq!(fs::read_to_string(trash.join("files/demo/marker"))?, "one");
        assert_eq!(
            fs::read_to_string(trash.join("files/demo.2/marker"))?,
            "two"
        );
        let info1 = fs::read_to_string(trash.join("info/demo.trashinfo"))?;
        let info2 = fs::read_to_string(trash.join("info/demo.2.trashinfo"))?;
        assert!(info1.starts_with("[Trash Info]\nPath="));
        assert!(info1.contains(&percent_encode_path(first.to_str().unwrap())));
        assert!(info2.contains(&percent_encode_path(second.to_str().unwrap())));
        Ok(())
    }
}
