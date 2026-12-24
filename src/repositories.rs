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
    let mut lines =
        vec!["Repository cleanup proposal (macOS Trash, not permanent deletion):".into()];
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
    process::available("osascript")?;
    Ok(approved)
}

pub fn trash_approved(approved: &[Approved]) -> Result<()> {
    if approved.is_empty() {
        return Ok(());
    }
    let git = Git::find()?;
    let osascript = process::available("osascript")?;
    for entry in approved {
        entry.recheck(&git)?;
    }
    for entry in approved {
        entry.recheck(&git)?;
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

        println!(
            "{} {}",
            Tone::Success.stdout("Moved to Trash:"),
            entry.repository.path.display()
        );
    }
    Ok(())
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
