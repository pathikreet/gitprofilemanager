use std::{

    fs,

    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Output},
};

use anyhow::Result;

fn cli(home: &Path, args: &[&str]) -> Result<Output> {
    invoke(Path::new(env!("CARGO_BIN_EXE_gpm")), home, args)
}

#[test]
fn migration_requires_saved_profiles_and_rejects_profile_selection() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let preview = cli(&home, &["setup", "--migrate", "--preview"])?;
    assert!(!preview.status.success());
    assert!(String::from_utf8(preview.stderr)?.contains("There are no saved profiles to migrate"));
    let conflicting = cli(&home, &["setup", "--migrate", "--profile", "personal"])?;
    assert!(!conflicting.status.success());
    assert!(String::from_utf8(conflicting.stderr)?.contains("cannot be used with"));
    assert!(!home.join("state").exists());
    assert!(!home.join(".gitconfig").exists());
    Ok(())
}

fn command(exe: &Path, home: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

fn invoke(exe: &Path, home: &Path, args: &[&str]) -> Result<Output> {
    Ok(command(exe, home)
        .arg("--state-dir")
        .arg(home.join("state"))
        .args(args)
        .output()?)
}

fn write_history(home: &Path, dir: &Path, revision: u64) -> Result<Vec<u8>> {
    let manifest = serde_json::json!({
        "schema": 1,
        "global": home.join(".gitconfig"),
        "baseline": {},
        "revisions": [{"id": revision, "profiles": {"entries": {}, "archive": null}, "files": {}}],
        "pending": null,
        "ledger": {"total_bytes": 0, "revisions": {}},
    });
    write_manifest(dir, manifest)
}

fn write_manifest(dir: &Path, mut manifest: serde_json::Value) -> Result<Vec<u8>> {
    let bytes = loop {
        let bytes = serde_json::to_vec(&manifest)?;
        if manifest["ledger"]["total_bytes"] == bytes.len() {
            break bytes;
        }
        manifest["ledger"]["total_bytes"] = bytes.len().into();
    };
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    let path = dir.join("manifest.json");
    fs::write(&path, &bytes)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(bytes)
}

#[test]
fn installed_copies_use_the_same_confirmed_state() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let shared = home.join("Library/Application Support/GitProfileManager");
    let legacy = home.join(".local/bin/.gitprofilemanager");
    let first = home.join("bin/gpm");
    let second = home.join(".local/bin/gpm");
    for exe in [&first, &second] {
        fs::create_dir_all(exe.parent().unwrap())?;
        fs::copy(env!("CARGO_BIN_EXE_gpm"), exe)?;
    }

    let shared_manifest = write_history(&home, &shared, 7)?;
    for exe in [&first, &second] {
        let history = command(exe, &home).arg("history").output()?;
        assert!(history.status.success(), "{:?}", history.stderr);
        assert!(String::from_utf8(history.stdout)?.contains("7: 0 profiles"));
    }
    let legacy_manifest = write_history(&home, &legacy, 3)?;
    let blocked = command(&first, &home).arg("state").output()?;
    assert!(!blocked.status.success());
    let choices = String::from_utf8(blocked.stdout)?;
    assert!(choices.contains(shared.to_str().unwrap()));
    assert!(choices.contains(legacy.to_str().unwrap()));
    let preference = home.join(".gitprofilemanager-state-dir");
    assert!(!preference.exists());

    let selected = command(&first, &home)
        .args(["state", "--state-dir"])
        .arg(&legacy)
        .output()?;
    assert!(selected.status.success(), "{:?}", selected.stderr);
    assert_eq!(fs::read_to_string(&preference)?, legacy.to_str().unwrap());
    assert_eq!(
        fs::metadata(&preference)?.permissions().mode() & 0o777,
        0o600
    );
    for exe in [&first, &second] {
        let history = command(exe, &home).arg("history").output()?;
        assert!(history.status.success(), "{:?}", history.stderr);
        assert!(String::from_utf8(history.stdout)?.contains("3: 0 profiles"));
    }
    let outside = command(&second, &home)
        .arg("history")
        .env("GITPROFILEMANAGER_STATE_DIR", &shared)
        .output()?;
    assert!(outside.status.success(), "{:?}", outside.stderr);
    assert!(String::from_utf8(outside.stdout)?.contains("7: 0 profiles"));
    assert_eq!(fs::read(shared.join("manifest.json"))?, shared_manifest);
    assert_eq!(fs::read(legacy.join("manifest.json"))?, legacy_manifest);
    assert_eq!(fs::read_to_string(&preference)?, legacy.to_str().unwrap());
    Ok(())
}

#[test]
fn installer_path_setup_uses_the_login_file_without_a_terminal() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let exe = home.join(".local/bin/gpm");
    fs::create_dir_all(exe.parent().unwrap())?;
    fs::copy(env!("CARGO_BIN_EXE_gpm"), &exe)?;
    let startup = home.join(".bash_login");
    let original = "# Existing login configuration\n";
    fs::write(&startup, original)?;

    let installed = command(&exe, &home)
        .args(["add-to-path", "--yes", "--login-shell", "/bin/bash"])
        .output()?;
    assert!(installed.status.success(), "{:?}", installed.stderr);
    let configured = fs::read_to_string(&startup)?;
    assert!(configured.starts_with(original));
    assert!(!home.join(".bash_profile").exists());
    let active = command(Path::new("/bin/bash"), &home)
        .args([
            "--noprofile",
            "--norc",
            "-c",
            ". \"$HOME/.bash_login\" && . \"$HOME/.bash_login\" && command -v gpm",
        ])
        .output()?;
    assert!(active.status.success(), "{:?}", active.stderr);

    assert_eq!(
        String::from_utf8(active.stdout)?.trim(),
        exe.to_str().unwrap()
    );

    let reinstall = command(&exe, &home)
        .args(["add-to-path", "--yes", "--login-shell", "/bin/bash"])
        .output()?;
    assert!(reinstall.status.success(), "{:?}", reinstall.stderr);
    assert_eq!(fs::read_to_string(&startup)?, configured);
    Ok(())
}

#[test]
fn installer_path_setup_reports_an_unsupported_shell_without_editing_files() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let exe = home.join(".local/bin/gpm");
    fs::create_dir_all(exe.parent().unwrap())?;
    fs::copy(env!("CARGO_BIN_EXE_gpm"), &exe)?;
    let result = command(&exe, &home)
        .args(["add-to-path", "--yes", "--login-shell", "/bin/fish"])
        .output()?;
    assert!(!result.status.success());
    assert!(String::from_utf8(result.stderr)?.contains("supports zsh and Bash"));
    assert_eq!(fs::read_dir(&home)?.count(), 1);
    Ok(())
}

#[test]
fn state_selection_never_invents_history_for_an_existing_managed_config() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let global = home.join(".gitconfig");
    fs::write(
        &global,
        "# Managed by GitProfileManager. Do not edit the routes here.\n",
    )?;
    let exe = home.join("bin/gpm");
    fs::create_dir(exe.parent().unwrap())?;
    fs::copy(env!("CARGO_BIN_EXE_gpm"), &exe)?;

    let history = command(&exe, &home).arg("history").output()?;
    assert!(!history.status.success());
    assert!(String::from_utf8(history.stderr)?.contains("original state directory was not found"));
    let missing = command(&exe, &home)
        .args(["state", "--state-dir"])
        .arg(home.join("missing"))
        .output()?;
    assert!(!missing.status.success());
    assert!(!home.join(".gitprofilemanager-state-dir").exists());
    assert!(!home.join("Library").exists());

    let custom = home.join("my custom state");
    let before = write_history(&home, &custom, 5)?;
    let chosen = command(&exe, &home)
        .arg("state")
        .env("GITPROFILEMANAGER_STATE_DIR", &custom)
        .output()?;
    assert!(chosen.status.success(), "{:?}", chosen.stderr);
    let history = command(&exe, &home).arg("history").output()?;
    assert!(history.status.success(), "{:?}", history.stderr);
    assert!(String::from_utf8(history.stdout)?.contains("5: 0 profiles"));
    assert_eq!(fs::read(custom.join("manifest.json"))?, before);
    Ok(())
}

#[test]
fn ordinary_gh_skips_the_launcher_and_forwards_options_to_the_global_cli() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let state = home.join("state");
    let launcher = state.join("gitprofilemanager-gh-bin");
    let bin = home.join("bin");
    for path in [&state, &launcher, &bin] {
        fs::DirBuilder::new().create(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    symlink(env!("CARGO_BIN_EXE_gpm"), launcher.join("gh"))?;
    let gh = bin.join("gh");
    fs::write(
        &gh,
        "#!/bin/sh\nprintf '%s\\n' \"$GH_CONFIG_DIR\" \"$@\"\nexit 17\n",
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700))?;
    let output = Command::new("/bin/sh")
        .args(["-c", "gh --help -- 'two words'"])
        .current_dir(&home)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", std::env::join_paths([&launcher, &bin])?)
        .env("GH_CONFIG_DIR", home.join("custom-global"))
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(17),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)?,
        format!(
            "{}\n--help\n--\ntwo words\n",
            home.join("custom-global").display()
        )
    );
    assert!(!state.join("manifest.json").exists());
    Ok(())
}

#[test]
fn sourced_setup_applies_only_the_approved_startup_file_in_the_caller() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let script = cli(&home, &["setup-shell"])?;
    assert!(script.status.success());

    let script = String::from_utf8(script.stdout)?;
    let startup = home.join("it's my shell.rc");
    fs::write(&startup, "gpm_test_loaded=applied\n")?;
    let fake_gpm = home.join("gpm");
    fs::write(
        &fake_gpm,
        "#!/bin/sh\n[ \"$*\" = 'setup --profile test' ] || exit 54\nprintf 'normal setup output\\n'\nif [ \"$TEST_APPROVE\" = yes ]; then\n    printf '%s\\n' \"$TEST_STARTUP\" >&3\nfi\n",
    )?;
    fs::set_permissions(&fake_gpm, fs::Permissions::from_mode(0o700))?;

    for (approve, expected) in [("no", "unchanged"), ("yes", "applied")] {
        let output = Command::new("/bin/bash")

            .args(["--noprofile", "--norc", "-c", "gpm_test_loaded=unchanged; . /dev/fd/3 --profile test 3<<<\"$1\" && printf '%s\\n' \"$gpm_test_loaded\"", "test-bash", &script])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &home)
            .env("TEST_APPROVE", approve)
            .env("TEST_STARTUP", &startup)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout)?.trim(), expected);
        assert_eq!(output.stderr, b"normal setup output\n");
    }
    Ok(())
}

#[test]
fn uninstall_previews_portable_removal_and_refuses_a_managed_config_with_no_state() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let bin = home.join("bin");
    fs::create_dir(&bin)?;
    let installed = bin.join("gpm");
    fs::copy(env!("CARGO_BIN_EXE_gpm"), &installed)?;

    let preview = invoke(&installed, &home, &["uninstall", "--preview"])?;
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let output = String::from_utf8(preview.stdout)?;
    assert!(output.contains(&format!("Remove executable: {}", installed.display())));
    assert!(output.contains("Keep private state:"));
    assert!(installed.exists());
    assert!(!home.join("state").exists());

    let global = home.join(".gitconfig");

    let managed = b"[init]\n\tdefaultBranch = main\n\n# Managed by GitProfileManager. Do not edit the routes here.\n";
    fs::write(&global, managed)?;
    let blocked = invoke(&installed, &home, &["uninstall"])?;
    assert!(!blocked.status.success());
    assert!(String::from_utf8(blocked.stderr)?.contains("Use the original state directory"));
    assert!(installed.exists());
    assert_eq!(fs::read(&global)?, managed);
    Ok(())
}

#[test]
fn help_version_and_runtime_errors_use_gpm_name() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let help = cli(&home, &["--help"])?;
    assert!(help.status.success());
    let help_text = std::str::from_utf8(&help.stdout)?;
    assert!(help_text.contains("Usage: gpm [OPTIONS] <COMMAND>"));
    assert!(help_text.contains("-v, --version"));

    let removed = cli(&home, &["gh", "auth", "status"])?;
    assert!(!removed.status.success());
    assert!(String::from_utf8(removed.stderr)?.contains("unrecognized subcommand 'gh'"));
    let short_help = cli(&home, &["-h"])?;
    assert!(short_help.status.success());
    assert_eq!(short_help.stdout, help.stdout);
    let version = cli(&home, &["--version"])?;
    assert!(version.status.success());
    assert_eq!(
        version.stdout,
        concat!("gpm ", env!("CARGO_PKG_VERSION"), "\n").as_bytes()
    );
    for arg in ["-v", "-V"] {
        let short_version = cli(&home, &[arg])?;
        assert!(short_version.status.success());
        assert_eq!(short_version.stdout, version.stdout);
    }
    assert!(!home.join("state").exists());
    assert!(!home.join(".gitconfig").exists());
    let missing = cli(&home, &["remove", "missing", "--preview"])?;
    assert!(!missing.status.success());
    assert!(String::from_utf8(missing.stderr)?.starts_with("gpm: "));
    Ok(())
}

#[test]
fn nuke_without_history_matches_initial_rollback_and_writes_nothing() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let nuke = cli(&home, &["nuke", "--preview"])?;
    let rollback = cli(&home, &["rollback", "--initial", "--preview"])?;
    assert!(!nuke.status.success());
    assert_eq!(nuke.status.code(), rollback.status.code());
    assert_eq!(nuke.stderr, rollback.stderr);
    assert!(String::from_utf8(nuke.stderr)?.contains("There are no configuration changes"));
    assert!(!home.join("state").exists());
    assert!(!home.join(".gitconfig").exists());
    Ok(())
}

#[test]
fn listing_and_setup_preview_never_create_state_or_config() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let list = cli(&home, &["list"])?;
    assert!(
        list.status.success(),
        "{}",
        String::from_utf8_lossy(&list.stderr)
    );
    assert_eq!(list.stdout, b"No managed profiles.\n");
    let preview = cli(&home, &["setup", "--preview"])?;
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    assert!(String::from_utf8(preview.stdout)?.contains("Global routing entry point"));
    assert!(!home.join("state").exists());
    assert!(!home.join(".gitconfig").exists());
    Ok(())
}

#[test]
fn setup_preview_finds_adoptable_profiles_outside_their_roots() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let global = home.join(".gitconfig");
    let target = home.join(".gitconfig-work");
    let rules = b"[includeIf \"gitdir:~/work/\"]\n\tpath = .gitconfig-work\n[includeIf \"gitdir/i:~/other/\"]\n\tpath = .gitconfig-work\n[includeIf \"gitdir:~/wild*/\"]\n\tpath = .gitconfig-work\n";
    let settings = b"[user]\n\tname = Existing Author\n\temail = existing@example.test\n[credential]\n\tusername = private-fixture-account\n";
    fs::write(&global, rules)?;
    fs::write(&target, settings)?;
    let preview = cli(&home, &["setup", "--profile", "personal", "--preview"])?;
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let stdout = String::from_utf8(preview.stdout)?;
    let stderr = String::from_utf8(preview.stderr)?;
    assert!(stdout.contains("Existing directory profiles available to adopt: 1"));
    assert!(stderr.contains("case-insensitive directory include"));
    assert!(stderr.contains("pattern or non-directory selector"));
    assert!(!stdout.contains("private-fixture-account"));
    assert!(!stderr.contains("private-fixture-account"));
    assert!(!home.join("state").exists());
    assert_eq!(fs::read(global)?, rules);
    assert_eq!(fs::read(target)?, settings);
    Ok(())
}

#[test]
fn check_explains_that_a_parent_directory_is_not_a_repository() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let check = cli(&home, &["check", "."])?;
    assert!(!check.status.success());
    assert!(String::from_utf8(check.stderr)?.contains("Pass a Git repository path"));
    Ok(())
}

#[test]
fn check_reads_https_context_without_printing_credentials() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let config = [
        vec!["init", "-q"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.example/org/repo.git",
        ],
        vec![
            "config",
            "--local",
            "credential.https://github.example.username",
            "unmanaged-user-value",
        ],
        vec![
            "config",
            "--local",
            "credential.https://github.example.helper",
            "!private-helper-value",
        ],
    ];
    for args in config {
        let output = Command::new("/usr/bin/git")
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let check = cli(&home, &["check"])?;
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let text = String::from_utf8(check.stdout)?;
    assert!(text.contains("Matching credential username is set (value hidden)."));
    assert!(text.contains("Matching nonempty credential helper setting: yes"));
    assert!(!text.contains("unmanaged-user-value"));
    assert!(!text.contains("private-helper-value"));
    Ok(())
}

#[test]
fn check_distinguishes_adopted_origin_other_accounts_and_gh_login_scope() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let work = home.join("work");
    let personal = home.join("personal");
    let global = home.join(".gitconfig");
    let adopted = home.join(".gitconfig-work");
    let global_config = "[includeIf \"gitdir:~/work/\"]\n\tpath = .gitconfig-work\n";
    let adopted_config = "[user]\n\tname = Existing Author\n\temail = work@example.test\n\
        [credential \"https://github.example\"]\n\thelper = !existing-helper\n";
    fs::write(&global, global_config)?;
    fs::write(&adopted, adopted_config)?;
    for (root, host) in [(&work, "github.example"), (&personal, "github.com")] {
        let repo = root.join("repo");
        fs::create_dir_all(&repo)?;
        let url = format!("https://{host}/org/repo.git");
        for args in [&["init", "-q"][..], &["remote", "add", "origin", &url]] {
            let output = command(Path::new("/usr/bin/git"), &home)
                .current_dir(&repo)
                .args(args)
                .output()?;
            assert!(output.status.success(), "{:?}", output.stderr);
        }
    }

    let route = |account| {
        serde_json::json!({
            "name": "Fixture Author",
            "email": "author@example.test",
            "accounts": {"github.com": {"user": account, "method": "gh"}},
        })
    };
    let state = home.join("state");
    let manifest = write_manifest(
        &state,
        serde_json::json!({
            "schema": 1,
            "global": global,
            "baseline": {},
            "revisions": [{
                "id": 1,
                "profiles": {
                    "entries": {
                        "work": {"routes": {(work.to_str().unwrap()): route("work-login")}},
                        "personal": {
                            "routes": {(personal.to_str().unwrap()): route("personal-login")},
                            "gh_isolated": true,
                        },
                    },
                    "adopted": {(work.to_str().unwrap()): {
                        "file": adopted,
                        "key": "includeif.gitdir:~/work/.path",
                        "value": ".gitconfig-work",
                        "author_name": "Existing Author",
                        "author_email": "work@example.test",
                        "in_place": true,
                    }},
                },
                "files": {},
            }],
            "pending": null,
            "ledger": {"total_bytes": 0, "revisions": {}},
        }),
    )?;

    let check = |directory| {
        command(Path::new(env!("CARGO_BIN_EXE_gpm")), &home)
            .current_dir(directory)
            .arg("--state-dir")
            .arg(&state)
            .args(["check", "."])
            .output()
    };
    let result = check(work.join("repo"))?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = String::from_utf8(result.stdout)?;
    assert!(output.contains("Profile GitHub CLI (gh): global config (no separate login)."));
    assert!(output.contains("Origin HTTPS credentials for github.example: existing Git settings"));
    assert!(output.contains("Matching nonempty credential helper setting: yes"));
    assert!(output.contains(
        "Configured HTTPS accounts for other hosts (not used by origin):\n  github.com: work-login"
    ));
    assert!(!output.contains("Configured HTTPS account for github.com"));

    let result = check(personal.join("repo"))?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = String::from_utf8(result.stdout)?;
    assert!(output.contains("Profile GitHub CLI (gh): separate login configured"));
    assert!(output.contains("Configured HTTPS account for github.com: personal-login"));
    assert!(!output.contains("Configured HTTPS accounts for other hosts"));
    assert_eq!(fs::read_to_string(global)?, global_config);
    assert_eq!(fs::read_to_string(adopted)?, adopted_config);
    assert_eq!(fs::read(state.join("manifest.json"))?, manifest);
    Ok(())
}
