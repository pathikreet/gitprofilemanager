#[test]
fn global_plain_mode_and_redirected_reports_keep_script_output() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    for (command, expected) in [
        ("list", b"No managed profiles.\n".as_slice()),
        ("history", b"initial (protected baseline)\n".as_slice()),
    ] {
        let output = cli(&home, &[command])?;
        assert!(output.status.success());
        assert_eq!(output.stdout, expected);
        assert!(output.stderr.is_empty());
    }

    for (list, history) in [
        (["--plain", "list"], ["--plain", "history"]),
        (["list", "--plain"], ["history", "--plain"]),
    ] {
        let output = cli(&home, &list)?;
        assert!(output.status.success() && output.stderr.is_empty());
        let listing = String::from_utf8(output.stdout)?;
        assert!(listing.starts_with("No managed profiles\n"));
        assert!(listing.contains("Run `gpm setup` to create a profile and add a folder."));
        let output = cli(&home, &history)?;
        assert!(output.status.success() && output.stderr.is_empty());

        let history = String::from_utf8(output.stdout)?;
        assert!(history.starts_with("No saved revisions\n"));
        assert!(history.contains("Original Git configuration (protected baseline)"));
        assert!(!history.contains("gpm rollback"));
    }
    let preview = cli(&home, &["setup", "--plain", "--preview"])?;
    assert!(preview.status.success());
    assert!(String::from_utf8(preview.stdout)?.contains("Global routing entry point:"));
    let shell = cli(&home, &["setup-shell", "--plain"])?;
    assert!(shell.status.success());
    assert_eq!(shell.stdout, include_bytes!("../scripts/setup-shell.sh"));
    assert!(shell.stderr.is_empty());
    assert!(!home.join("state").exists());
    assert!(!home.join(".gitconfig").exists());
    Ok(())
}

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

const EARLIER_GIT_CONFIG: &str = "[user]\n\tname = Earlier Author\n";
const CURRENT_GIT_CONFIG: &str = "[user]\n\tname = Current Author\n";

fn write_rollback_history(home: &Path) -> Result<Vec<u8>> {
    let global = home.join(".gitconfig");

    let image =
        |config: &str| serde_json::json!({"File": {"mode": 0o600, "bytes": config.as_bytes()}});
    let revision = |id, config| {
        serde_json::json!({
            "id": id, "profiles": {"entries": {}, "archive": null}, "files": {(global.to_str().unwrap()): image(config)},
        })
    };
    fs::write(&global, CURRENT_GIT_CONFIG)?;
    fs::set_permissions(&global, fs::Permissions::from_mode(0o600))?;
    write_manifest(
        &home.join("state"),
        serde_json::json!({
            "schema": 1,
            "global": global,
            "baseline": {(global.to_str().unwrap()): image("[user]\n\tname = Original Author\n")},
            "revisions": [revision(1, "[user]\n\tname = First Author\n"), revision(4, EARLIER_GIT_CONFIG), revision(7, CURRENT_GIT_CONFIG)],
            "pending": null,
            "ledger": {"total_bytes": 0, "revisions": {}},
        }),
    )
}

#[cfg(target_os = "macos")]
#[test]
fn plain_colors_follow_each_output_stream_and_terminal_preferences() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let exe = Path::new(env!("CARGO_BIN_EXE_gpm"));
    let state = home.join("state");
    write_rollback_history(&home)?;
    let terminal = |term: &str, no_color: bool, args: &[&str]| -> Result<Output> {
        let mut script = command(Path::new("/usr/bin/script"), &home);
        script
            .args(["-q", "/dev/null"])
            .arg(exe)
            .arg("--state-dir")
            .arg(&state)
            .arg("--plain")
            .args(args)
            .env("TERM", term);
        if no_color {
            script.env("NO_COLOR", "1");
        }
        Ok(script.output()?)
    };

    for (term, no_color, color) in [
        ("xterm-256color", false, true),
        ("xterm-256color", true, false),
        ("dumb", false, false),
    ] {
        for (args, text) in [
            (&["list"][..], "No managed profiles"),
            (&["rollback", "--preview"], "Proposed revision: 8"),
            (&["state"], "Reusing state at"),
            (&["-h"], "Usage"),
        ] {
            let output = terminal(term, no_color, args)?;
            let screen = String::from_utf8(output.stdout)?;
            assert!(
                output.status.success() && screen.contains(text),
                "{args:?}: {screen:?}"
            );
            assert_eq!(screen.contains('\x1b'), color, "{args:?}: {screen:?}");
        }
    }

    let script = terminal("xterm-256color", false, &["setup-shell"])?;
    assert!(script.status.success());

    assert_eq!(
        String::from_utf8(script.stdout)?
            .replace("\r\n", "\n")
            .replace("^D\u{8}\u{8}", ""),
        include_str!("../scripts/setup-shell.sh")
    );

    let redirected = home.join("help.txt");
    let help = command(Path::new("/usr/bin/script"), &home)
        .args([
            "-q",
            "/dev/null",
            "/bin/sh",
            "-c",
            "output=$1; shift; exec \"$@\" > \"$output\"",
            "sh",
        ])
        .arg(&redirected)
        .arg(exe)
        .args(["--plain", "-h"])
        .env("TERM", "xterm-256color")
        .env("CLICOLOR_FORCE", "1")
        .output()?;
    assert!(help.status.success());
    let contents = fs::read_to_string(redirected)?;
    assert!(contents.contains("Usage: gpm") && !contents.contains('\x1b'));

    let error = terminal("xterm-256color", false, &["rollback", "99", "--preview"])?;
    assert!(!error.status.success());
    let error = String::from_utf8(error.stdout)?;
    assert!(
        error.contains('\x1b') && error.contains("That revision is not retained."),
        "{error:?}"
    );
    Ok(())
}

#[test]
fn history_redirected_plain_lists_only_revisions() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let manifest = write_rollback_history(&home)?;
    let output = cli(&home, &["history", "--plain"])?;

    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{:?}",
        output.stderr
    );

    assert_eq!(
        output.stdout,
        b"Revision 7 (current)\nRevision 4\nRevision 1\nOriginal Git configuration (protected baseline)\n"
    );
    let redirected = cli(&home, &["history"])?;
    assert!(redirected.status.success());
    assert_eq!(
        redirected.stdout,
        b"initial (protected baseline)\n1: 0 profiles\n4: 0 profiles\n7: 0 profiles\n"
    );
    assert_eq!(fs::read(home.join("state/manifest.json"))?, manifest);

    assert_eq!(
        fs::read_to_string(home.join(".gitconfig"))?,
        CURRENT_GIT_CONFIG
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn run_in_terminal(home: &Path, args: &[&str], keys: &[u8]) -> Result<String> {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::Stdio;

    let exe = Path::new(env!("CARGO_BIN_EXE_gpm"));
    let mut script = command(Path::new("/usr/bin/script"), home);
    script
        .args([
            "-q",
            "/dev/null",
            "/bin/sh",
            "-c",
            "stty rows 26 cols 100; exec \"$@\"",
            "sh",
            env!("CARGO_BIN_EXE_gpm"),
        ])
        .args(args)
        .arg("--state-dir")
        .arg(home.join("state"));
    let mut script = script
        .env(
            "PATH",
            std::env::join_paths([
                exe.parent().unwrap(),
                Path::new("/usr/bin"),
                Path::new("/bin"),
            ])?,
        )
        .env("TERM", "xterm-256color")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut output = BufReader::new(script.stdout.take().unwrap());
    let mut terminal = Vec::new();
    let ready: &[u8] = if args.contains(&"--plain") {
        b"or 0 to go back: "
    } else {
        b"\x1b[?1049h"
    };
    while !terminal.ends_with(ready) {
        assert_ne!(
            output.read_until(ready[ready.len() - 1], &mut terminal)?,
            0,
            "{terminal:?}"
        );
    }
    script.stdin.as_mut().unwrap().write_all(keys)?;
    output.read_to_end(&mut terminal)?;
    assert!(script.wait()?.success(), "{terminal:?}");
    Ok(String::from_utf8(terminal)?.replace("\r\n", "\n"))
}

#[cfg(target_os = "macos")]
#[test]

fn getting_started_reuses_global_identity_and_leaves_existing_sign_in_alone() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let original = b"[user]\n\tname = Existing Author\n\temail = global@example.test\n[core]\n\tautocrlf = false\n";
    fs::write(home.join(".gitconfig"), original)?;
    let gh = home.join(".config/gh");
    fs::create_dir_all(&gh)?;
    let gh_config = b"git_protocol: ssh\n";
    fs::write(gh.join("config.yml"), gh_config)?;

    let terminal = run_in_terminal(
        &home,
        &["setup", "--plain"],
        b"\n\n~/work\n\nwork@example.test\n\n\n\n1\n\n2\n\n3\n\n4\n\n5\n2\n",
    )?;

    let steps = [
        "Getting Started / Step 1 of 5 / Start with your existing Git setup",
        "Getting Started / Step 2 of 5 / Choose a folder",
        "Getting Started / Step 3 of 5 / Keep your existing Git settings",
        "Getting Started / Step 4 of 5 / GitHub CLI sign-in",
        "Getting Started / Step 5 of 5 / Review and apply",
        "Apply changes?",
    ];
    let mut remaining = terminal.as_str();
    for step in steps {
        remaining = remaining
            .split_once(step)
            .unwrap_or_else(|| panic!("Missing or out-of-order {step}:\n{terminal}"))
            .1;
    }

    let (review, _) = terminal.split_once("Apply changes?").unwrap();
    assert!(review.contains("Reuse my current Git name and email"));
    assert!(review.contains("Commit author: Existing Author <work@example.test>"));
    assert!(review.contains("Use profile settings first in matching folders"));
    assert!(review.contains("Keep GitHub CLI sign-in as it is."));
    assert!(review.contains("Proposed revision: 1"));
    assert!(review.contains(&format!(
        "create {}",
        home.join(".gitconfig-work").display()
    )));
    assert_eq!(
        fs::read(home.join(".gitconfig.gitprofilemanager-original"))?,
        original
    );
    assert_eq!(fs::read(gh.join("config.yml"))?, gh_config);
    assert!(home.join("state/manifest.json").is_file());

    let git = |directory: &Path, args: &[&str]| {
        command(Path::new("/usr/bin/git"), &home)
            .arg("-C")
            .arg(directory)
            .args(args)
            .output()
    };
    let work = home.join("work");
    assert!(git(&work, &["init", "-q"])?.status.success());
    for (directory, email) in [
        (&work, "work@example.test\n"),
        (&home, "global@example.test\n"),
    ] {
        let output = git(directory, &["config", "--get", "user.email"])?;
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout)?, email);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]

fn getting_started_adopts_a_differently_named_profile_without_creating_work() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let original = b"[includeIf \"gitdir:~/personal/\"]\n\tpath = .gitconfig-personal\n";
    let author = b"[user]\n\tname = Existing Author\n\temail = personal@example.test\n";
    let source = home.join(".gitconfig-personal");
    fs::write(home.join(".gitconfig"), original)?;
    fs::write(&source, author)?;

    let terminal = run_in_terminal(&home, &["setup", "--plain"], b"\n\n\n\n\n\n\n\n1\n\n5\n2\n")?;
    assert!(terminal.contains("Continue with adopted folders"));
    assert!(terminal.contains("Leave existing Git settings untouched in"));
    assert!(!terminal.contains("Choose a folder for work"));
    assert_eq!(fs::read(source)?, author);
    assert!(fs::read(home.join(".gitconfig"))?.ends_with(original));
    assert!(!home.join(".gitconfig-work").exists());
    let profiles = cli(&home, &["list", "--plain"])?;
    assert!(profiles.status.success());
    let profiles = String::from_utf8(profiles.stdout)?;
    assert!(profiles.contains("1 profile, 1 folder"), "{profiles}");
    assert!(profiles.contains("personal@example.test"), "{profiles}");

    let returning = run_in_terminal(
        &home,
        &["setup", "--profile", "personal", "--plain"],
        b"0\n2\n",
    )?;
    assert!(
        returning.contains("Setup / Configure profiles"),
        "{returning}"
    );

    assert!(!returning.contains("Getting Started"));
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]

fn getting_started_can_go_back_and_cancel_without_writing_the_draft() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let original = b"[user]\n\tname = Existing Author\n\temail = global@example.test\n";
    fs::write(home.join(".gitconfig"), original)?;

    let terminal = run_in_terminal(
        &home,
        &["setup", "--plain"],
        b"\n\n~/work\n\n\n\n\n\n5\n0\n4\n\n0\n0\n0\n0\n0\n2\n",
    )?;
    let (_, after_declining) = terminal.split_once("Apply changes?").unwrap();
    assert!(after_declining.contains("Proposed revision: 1"));
    assert!(terminal.contains("Edit folder or commit identity"));
    assert_eq!(
        terminal
            .matches("Step 1 of 5 / Start with your existing Git setup")
            .count(),
        2
    );
    assert!(terminal.contains("Setup canceled; Git configuration was not changed."));
    assert_eq!(fs::read(home.join(".gitconfig"))?, original);
    assert!(!home.join(".gitconfig-work").exists());
    assert!(!home.join("work").exists());
    assert!(!home.join("state").exists());
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn history_plain_shows_details_and_rollback_command_only_for_the_selection() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let manifest = write_rollback_history(&home)?;

    let args = ["history", "--plain"];
    let terminal = run_in_terminal(&home, &args, b"2\n")?;
    let (menu, details) = terminal.split_once("or 0 to go back: ").unwrap();
    assert!(menu.contains("1.   Revision 7 (current)"), "{menu:?}");
    assert!(menu.contains("2.   Revision 4"), "{menu:?}");
    assert!(!menu.contains("Profiles") && !menu.contains("gpm rollback"));
    assert!(details.contains("\nRevision 4\n") && details.contains("Profiles (0): none"));

    assert!(
        details.contains("\n  Rollback: gpm rollback 4\n"),
        "{details:?}"
    );
    assert!(!details.contains("Revision 7") && !details.contains("--initial"));
    assert!(!terminal.contains('\x1b'));

    let current = run_in_terminal(&home, &args, b"\n")?;
    assert!(current.contains("No rollback is needed.") && !current.contains("gpm rollback"));
    let baseline = run_in_terminal(&home, &args, b"4\n")?;
    assert!(baseline.contains("\n  Rollback: gpm rollback --initial\n"));
    assert_eq!(fs::read(home.join("state/manifest.json"))?, manifest);
    assert_eq!(
        fs::read_to_string(home.join(".gitconfig"))?,
        CURRENT_GIT_CONFIG
    );
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn history_tui_restores_selected_revision_only_after_approval() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let manifest = write_rollback_history(&home)?;
    let global = home.join(".gitconfig");
    let state = home.join("state");

    let canceled = run_in_terminal(&home, &["history"], b"j\r\r\r\x1b")?;
    assert!(canceled.contains("Cancel rollback"), "{canceled:?}");
    assert_eq!(fs::read_to_string(&global)?, CURRENT_GIT_CONFIG);
    assert_eq!(fs::read(state.join("manifest.json"))?, manifest);

    let external = "[user]\n\tname = Externally Changed Author\n";
    fs::write(&global, external)?;

    let blocked = run_in_terminal(&home, &["history"], b"j\r\r\x1b")?;
    assert!(blocked.contains(".gitconfig"), "{blocked:?}");
    assert!(!blocked.contains("Cancel rollback"));
    assert_eq!(fs::read_to_string(&global)?, external);
    assert_eq!(fs::read(state.join("manifest.json"))?, manifest);

    fs::write(&global, CURRENT_GIT_CONFIG)?;

    let approved = run_in_terminal(&home, &["history"], b"j\r\rj\r")?;
    assert!(approved.contains("Configuration applied."), "{approved:?}");
    assert_eq!(fs::read_to_string(&global)?, EARLIER_GIT_CONFIG);

    let stored: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("manifest.json"))?)?;
    let revisions = stored["revisions"].as_array().unwrap();
    let ids = revisions
        .iter()
        .map(|revision| revision["id"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, [1, 4, 7, 8]);
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn rollback_tui_distinguishes_preview_no_change_and_restore() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let manifest = write_rollback_history(&home)?;
    let global = home.join(".gitconfig");

    let preview = run_in_terminal(&home, &["rollback", "--preview"], b"\r")?;
    assert!(preview.contains("Rollback / Preview"), "{preview:?}");
    assert!(preview.contains(".gitconfig"), "{preview:?}");
    assert!(!preview.contains("Cancel rollback"));
    let unchanged = run_in_terminal(&home, &["rollback", "7"], b"\r")?;
    assert!(
        unchanged.contains("Rollback / Nothing to change"),
        "{unchanged:?}"
    );
    assert!(!unchanged.contains("Cancel rollback"));
    assert_eq!(fs::read_to_string(&global)?, CURRENT_GIT_CONFIG);
    assert_eq!(fs::read(home.join("state/manifest.json"))?, manifest);

    let restored = run_in_terminal(&home, &["rollback"], b"\rj\r")?;
    assert!(
        restored.contains("Rollback / Review changes"),
        "{restored:?}"
    );
    assert!(restored.contains("Cancel rollback"), "{restored:?}");
    assert_eq!(fs::read_to_string(&global)?, EARLIER_GIT_CONFIG);
    let baseline = run_in_terminal(&home, &["rollback", "--initial"], b"\rj\r")?;
    assert!(
        baseline.contains("Rollback / Review changes"),
        "{baseline:?}"
    );
    assert_eq!(
        fs::read_to_string(global)?,
        "[user]\n\tname = Original Author\n"
    );
    Ok(())
}

#[test]
fn list_plain_groups_saved_folders_without_changing_redirected_list() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let global = home.join(".gitconfig");
    let state = home.join("state");
    let personal = home.join("personal");
    let client = home.join("work client");
    let lab = home.join("work lab");

    let route = |name, accounts| serde_json::json!({"name": name, "email": "author@example.test", "accounts": accounts});
    let manifest = write_manifest(
        &state,
        serde_json::json!({
            "schema": 1,
            "global": global,
            "baseline": {},
            "revisions": [{
                "id": 1,
                "profiles": {"entries": {
                    "personal": {
                        "routes": {(personal.to_str().unwrap()): route("Personal Author", serde_json::json!({}))},
                    },
                    "work": {
                        "default_branch": "main",
                        "gh_isolated": true,
                        "routes": {
                            (client.to_str().unwrap()): route("Client Author", serde_json::json!({
                                "github.com": {"user": "client-login", "method": "keychain"}
                            })),
                            (lab.to_str().unwrap()): route("Lab Author", serde_json::json!({})),
                        },
                    },
                }, "archive": null},
                "files": {(global.to_str().unwrap()): "Missing"},
            }],
            "pending": null,
            "ledger": {"total_bytes": 0, "revisions": {}},
        }),
    )?;

    let plain = cli(&home, &["list", "--plain"])?;
    assert!(plain.status.success() && plain.stderr.is_empty());
    let listing = String::from_utf8(plain.stdout)?;
    assert!(listing.starts_with("Saved settings (read-only)\n  2 profiles, 3 folders\n"));

    let (personal_section, work_section) =
        listing.split_once("\nProfile: work (2 folders)\n").unwrap();
    assert!(personal_section.contains("\nProfile: personal (1 folder)\n"));
    assert!(personal_section.contains("No separate login configuration"));
    assert!(!personal_section.contains("client-login"));
    assert!(work_section.contains("A separate login configuration is enabled"));
    assert_eq!(
        work_section
            .matches("Default branch for new repositories: main")
            .count(),
        1
    );
    let (client_section, lab_section) = work_section
        .split_once(&format!("  Folder: {}\n", lab.display()))
        .unwrap();
    assert!(client_section.contains(&format!(
        "  Folder: {}\n    Commit author: Client Author",
        client.display()
    )));
    let keychain_label = if cfg!(target_os = "macos") {
        "macOS Keychain"
    } else {
        "macOS Keychain (macOS only)"
    };
    assert!(client_section.contains(&format!("github.com: client-login ({keychain_label})")));
    assert!(lab_section.contains("Git HTTPS accounts: none saved for this folder"));
    assert!(lab_section.contains("Run `gpm check` in a checkout"));
    assert!(!lab_section.contains("client-login"));
    assert!(!listing.contains('\x1b'));

    let redirected = cli(&home, &["list"])?;
    assert!(redirected.status.success() && redirected.stderr.is_empty());
    assert_eq!(
        String::from_utf8(redirected.stdout)?,
        format!(
            "personal  {}\n  author: Personal Author <author@example.test>\nwork  {}\n  author: Client Author <author@example.test>\n  initial branch: main\n  github.com: client-login ({keychain_label})\nwork  {}\n  author: Lab Author <author@example.test>\n  initial branch: main\n",
            personal.display(),
            client.display(),
            lab.display(),
        )
    );

    assert!(!global.exists());
    let config = "[user]\n\tname = Changed outside GPM\n";
    fs::write(&global, config)?;
    let drifted = cli(&home, &["list", "--plain"])?;
    assert!(drifted.status.success());
    assert_eq!(drifted.stdout, listing.as_bytes());
    let warning = String::from_utf8(drifted.stderr)?;
    assert!(warning.starts_with("[Drift Detected]"));
    assert!(warning.contains("gpm setup --preview"));
    assert_eq!(fs::read_to_string(global)?, config);
    assert_eq!(fs::read(state.join("manifest.json"))?, manifest);
    Ok(())
}

#[test]
fn installed_copies_use_the_same_confirmed_state() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let shared = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/GitProfileManager")
    } else {
        home.join(".local/state/gitprofilemanager")
    };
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
        .args(["state", "--plain", "--state-dir"])
        .arg(&legacy)
        .output()?;
    assert!(selected.status.success(), "{:?}", selected.stderr);
    assert_eq!(
        String::from_utf8(selected.stdout)?,
        format!("Reusing state at {}\n", legacy.display())
    );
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

    let setup_shell_desc = help_text
        .lines()
        .find(|line| line.trim_start().starts_with("setup-shell "))
        .expect("setup-shell command in top-level help");

    assert!(setup_shell_desc.contains("profile-aware GitHub CLI (gh)"));
    assert!(setup_shell_desc.contains("source <(gpm setup-shell)"));
    let shell_help = cli(&home, &["setup-shell", "-h"])?;
    assert!(shell_help.status.success() && shell_help.stderr.is_empty());
    let shell_help = String::from_utf8(shell_help.stdout)?;
    assert!(shell_help.contains("alone only prints the script"));
    assert!(shell_help.contains("fall back to your global login"));
    assert!(shell_help.contains("source <(gpm setup-shell)"));
    assert!(shell_help.contains(r#"source /dev/fd/3 3<<<"$(gpm setup-shell)""#));

    let migrate_desc = help_text
        .lines()
        .find(|line| line.trim_start().starts_with("migrate-install "))
        .expect("migrate-install command in top-level help");
    assert!(migrate_desc.contains("after moving or switching gpm installations"));
    let migrate_help = cli(&home, &["migrate-install", "-h"])?;
    assert!(migrate_help.status.success() && migrate_help.stderr.is_empty());
    let migrate_help = String::from_utf8(migrate_help.stdout)?;
    assert!(migrate_help.contains("new copy's full path"));
    assert!(migrate_help.contains(r#""$HOME/.local/bin/gpm" migrate-install --preview"#));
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
fn check_groups_identity_and_shows_only_origin_accounts() -> Result<()> {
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

    let bin = home.join("bin");
    let launcher = state.join("gitprofilemanager-gh-bin");
    fs::create_dir(&bin)?;
    fs::create_dir(&launcher)?;
    fs::write(bin.join("gh"), "#!/bin/sh\nexit 1\n")?;
    fs::set_permissions(bin.join("gh"), fs::Permissions::from_mode(0o700))?;
    symlink(env!("CARGO_BIN_EXE_gpm"), launcher.join("gh"))?;

    let global_gh = home.join("global-gh");
    let personal_gh = state.join("gh/personal");
    fs::create_dir_all(&global_gh)?;
    fs::create_dir_all(&personal_gh)?;
    fs::write(
        global_gh.join("hosts.yml"),
        "github.example:\n  user: work-gh\n  oauth_token: work-secret\n\
         github.com:\n  user: global-gh\n",
    )?;

    let check = |directory, use_launcher: bool, use_token: bool| -> Result<String> {
        let paths = if use_launcher {
            format!("{}:{}:/usr/bin:/bin", launcher.display(), bin.display())
        } else {
            format!("{}:/usr/bin:/bin", bin.display())
        };
        let mut check = command(Path::new(env!("CARGO_BIN_EXE_gpm")), &home);
        check
            .current_dir(directory)
            .env("PATH", paths)
            .env("GH_CONFIG_DIR", &global_gh)
            .arg("--state-dir")
            .arg(&state)
            .args(["check", "."]);
        if use_token {
            check.env("GH_ENTERPRISE_TOKEN", "test-token-secret");
        }
        let result = check.output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(String::from_utf8(result.stdout)?)
    };
    let output = check(work.join("repo"), true, false)?;
    assert!(output.contains("\n\nGit author identity\n  Git config: file:"));
    assert_eq!(output.matches(".gitconfig-work").count(), 1);
    assert!(output.contains("    user.name: Existing Author\n    user.email: work@example.test"));
    assert!(output.contains("\n\nGit HTTPS credentials (origin)\n  Host: github.example"));
    assert!(output.contains("Existing Git settings (kept by adoption"));
    assert!(output.contains("Matching nonempty credential helper setting: yes"));
    assert!(output.contains("\n\nGitHub CLI (gh)\n  Config: global"));
    assert!(
        output.contains("Login for github.example: work-gh (active in local config; not verified)")
    );
    for unrelated in [
        "work-login",
        "global-gh",
        "github.com",
        "work-secret",
        "existing-helper",
    ] {
        assert!(!output.contains(unrelated));
    }

    let output = check(work.join("repo"), true, true)?;
    assert!(output.contains("Login for github.example: overridden by GH_ENTERPRISE_TOKEN"));
    assert!(!output.contains("work-gh"));
    assert!(!output.contains("test-token-secret"));

    let output = check(personal.join("repo"), true, false)?;
    assert!(output.contains("Config: global (profile has no local login yet)"));
    assert!(output.contains("Login for github.com: global-gh"));
    fs::write(
        personal_gh.join("hosts.yml"),
        "github.com:\n  user: personal-gh\n",
    )?;
    let output = check(personal.join("repo"), true, false)?;
    assert!(output.contains("Managed login: personal-login"));
    assert!(output.contains("Config: profile-specific"));
    assert!(output.contains("Login for github.com: personal-gh"));
    let output = check(personal.join("repo"), false, false)?;
    assert!(output.contains("Config: global (GPM launcher is not first on PATH)"));
    assert!(output.contains("Login for github.com: global-gh"));
    assert!(!output.contains("Login for github.com: personal-gh"));
    assert_eq!(fs::read_to_string(global)?, global_config);
    assert_eq!(fs::read_to_string(adopted)?, adopted_config);
    assert_eq!(fs::read(state.join("manifest.json"))?, manifest);
    Ok(())
}

#[test]
fn credential_routing_preflight_is_checkout_scoped_and_advisory() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let work = home.join("work");
    let personal = home.join("personal");
    let work_repo = work.join("repo");
    let personal_repo = personal.join("repo");
    let state = home.join("state");
    let bin = home.join("bin");
    let launcher = state.join("gitprofilemanager-gh-bin");
    let global_gh = home.join("global-gh");
    let personal_gh = state.join("gh/personal");
    for path in [
        &work_repo,
        &personal_repo,
        &bin,
        &launcher,
        &global_gh,
        &personal_gh,
    ] {
        fs::create_dir_all(path)?;
    }
    let exe = Path::new(env!("CARGO_BIN_EXE_gpm")).canonicalize()?;
    symlink(&exe, bin.join("gpm"))?;
    symlink(&exe, launcher.join("gh"))?;

    fs::write(bin.join("gh"), "#!/bin/sh\nprintf '%s\\n' 'mock gh'\n")?;
    fs::set_permissions(bin.join("gh"), fs::Permissions::from_mode(0o700))?;
    let global_hosts = global_gh.join("hosts.yml");
    let personal_hosts = personal_gh.join("hosts.yml");
    fs::write(&global_hosts, "github.com:\n  user: work-login\n")?;
    fs::write(&personal_hosts, "github.com:\n  user: personal-login\n")?;
    let git = |repo: &Path, args: &[&str]| -> Result<()> {
        let output = command(Path::new("/usr/bin/git"), &home)
            .current_dir(repo)
            .args(args)
            .output()?;
        assert!(output.status.success(), "{:?}", output.stderr);
        Ok(())
    };
    for repo in [&work_repo, &personal_repo] {
        git(repo, &["init", "-q"])?;
        git(
            repo,
            &["remote", "add", "origin", "https://github.com/org/repo.git"],
        )?;
    }
    let child = work_repo.join("subdir");
    fs::create_dir(&child)?;
    let global = home.join(".gitconfig");
    let adopted = home.join(".gitconfig-work");
    let personal_file = home.join(".gitconfig-personal");
    let work_include = "[includeIf \"gitdir:~/work/\"]\n\tpath = .gitconfig-work\n";
    let personal_include = "[includeIf \"gitdir:~/personal/\"]\n\tpath = .gitconfig-personal\n";
    let reset = "[credential \"https://github.com\"]\n\thelper = \"\"\n\thelper = !sentinel-helper-do-not-print\n";
    let routed = |login: &str, directory: Option<&Path>| {
        let config = match directory {
            Some(directory) => format!(" --gh-config-dir '{}'", directory.display()),
            None => String::new(),
        };
        format!(
            "[credential \"https://github.com\"]\n\tusername = {login}\n\thelper = \"\"\n\thelper = \"!'{}' credential-helper 'github.com' '{login}'{config}\"\n",
            exe.display()
        )
    };

    let enterprise_credentials = "[credential \"https://github.example\"]\n\tusername = enterprise-work\n\thelper = !retained-helper\n";
    let adopted_config = format!("{enterprise_credentials}{}", routed("work-login", None));
    let personal_config = routed("personal-login", Some(&personal_gh));
    fs::write(&adopted, &adopted_config)?;
    fs::write(&personal_file, personal_config)?;
    let baseline = format!("{work_include}{reset}{personal_include}");
    fs::write(&global, &baseline)?;

    fs::set_permissions(&global, fs::Permissions::from_mode(0o600))?;
    let route = |account| {
        serde_json::json!({
            "name": "Fixture Author",
            "email": "author@example.test",
            "accounts": {"github.com": {"user": account, "method": "gh"}},
        })
    };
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

                        "author_name": "Fixture Author",
                        "author_email": "author@example.test",
                        "in_place": true,
                    }},
                },

                "files": {(global.to_str().unwrap()): {"File": {"mode": 0o600, "bytes": baseline.as_bytes()}}},
            }],
            "pending": null,
            "ledger": {"total_bytes": 0, "revisions": {}},
        }),
    )?;

    let with_env = |program: &Path, repo: &Path, use_launcher: bool| {
        let search = if use_launcher {
            format!("{}:{}:/usr/bin:/bin", launcher.display(), bin.display())
        } else {
            format!("{}:/usr/bin:/bin", bin.display())
        };
        let mut cmd = command(program, &home);
        cmd.current_dir(repo)
            .env("PATH", search)
            .env("GH_CONFIG_DIR", &global_gh)
            .env("GITPROFILEMANAGER_STATE_DIR", &state)
            .env("TERM", "xterm-256color");
        cmd
    };
    let in_checkout = |repo: &Path, use_launcher| with_env(&exe, repo, use_launcher);
    let run = |repo: &Path, args: &[&str]| in_checkout(repo, true).args(args).output();

    let banner = "[Credential Routing]";
    let priority_action = "`gpm setup` > Git profile priority > Prioritise profile settings";
    let mut affected_history = Vec::new();
    for args in [
        &["check"][..],
        &["list"],
        &["history"],
        &["setup", "--preview"],
        &["help"],
        &["--help"],
        &["--version"],
    ] {
        let result = run(&child, args)?;
        assert!(result.status.success(), "{args:?}: {:?}", result.stderr);
        if args == ["history"] {
            affected_history = result.stdout;
        }
        let warning = String::from_utf8(result.stderr)?;
        assert!(warning.starts_with(banner), "{args:?}: {warning}");
        assert_eq!(warning.matches(banner).count(), 1);

        assert!(warning.contains("\n| Git HTTPS"), "{warning:?}");

        let (block, _) = warning
            .split_once("\n\n")
            .expect("blank line below warning");
        let footer = block.lines().last().unwrap();
        assert!(!footer.is_empty() && footer.bytes().all(|byte| byte == b'-'));
        assert!(
            warning.contains("later credential helper reset removes the enrolled helper"),
            "{warning}"
        );
        assert!(warning.contains(".gitconfig"));

        assert_eq!(block.matches(priority_action).count(), 1, "{block}");
        for absent in [
            "\x1b",
            "sentinel-helper",
            "Drift Detected",
            "GitHub CLI for",
            "username differs",
        ] {
            assert!(!warning.contains(absent), "{warning}");
        }
    }
    assert_eq!(run(&work, &["history"])?.stderr, b"");
    let safe = run(&personal_repo, &["history"])?;
    assert!(safe.status.success());
    assert_eq!(safe.stderr, b"");
    assert_eq!(safe.stdout, affected_history);

    let destination = home.join("unregistered-clone");
    let clone_args = [
        "clone",
        "https://github.com/org/repo.git",
        destination.to_str().unwrap(),
    ];
    let outside = run(&home, &clone_args)?;
    let inside = run(&child, &clone_args)?;
    assert_eq!(inside.status, outside.status);
    assert!(!inside.status.success() && !destination.exists());
    assert_eq!(inside.stdout, outside.stdout);
    assert!(String::from_utf8(inside.stderr)?.starts_with(banner));
    assert!(!String::from_utf8(outside.stderr)?.contains(banner));
    let from_elsewhere = run(&personal_repo, &["check", work_repo.to_str().unwrap()])?;
    assert!(String::from_utf8(from_elsewhere.stderr)?.starts_with(banner));
    let direct = run(&child, &["setup-shell"])?;
    assert_eq!(direct.stdout, include_bytes!("../scripts/setup-shell.sh"));
    assert_eq!(String::from_utf8(direct.stderr)?.matches(banner).count(), 1);
    let hidden = run(
        &child,
        &["credential-helper", "github.com", "work-login", "erase"],
    )?;
    assert!(hidden.status.success() && hidden.stdout.is_empty() && hidden.stderr.is_empty());

    let launched = with_env(&launcher.join("gh"), &child, true)
        .arg("status")
        .output()?;
    assert!(launched.status.success() && launched.stderr.is_empty());
    assert_eq!(launched.stdout, b"mock gh\n");
    let sourced = with_env(Path::new("/bin/bash"), &child, true)
        .args([
            "--noprofile",
            "--norc",
            "-c",
            "source <(gpm setup-shell) --preview",
        ])
        .output()?;
    assert!(sourced.status.success(), "{:?}", sourced.stderr);
    assert_eq!(
        String::from_utf8(sourced.stderr)?.matches(banner).count(),
        1
    );
    let help = in_checkout(&child, true)
        .env_remove("GITPROFILEMANAGER_STATE_DIR")
        .arg("--state-dir")
        .arg(&state)
        .arg("--help")
        .output()?;
    assert!(help.status.success());
    assert!(String::from_utf8(help.stderr)?.starts_with(banner));

    #[cfg(target_os = "macos")]
    for (no_color, plain, term, colored) in [
        (false, false, "xterm-256color", true),
        (true, false, "xterm-256color", false),
        (false, true, "xterm-256color", true),
        (true, true, "xterm-256color", false),
        (false, false, "dumb", false),
    ] {
        let mut script = with_env(Path::new("/usr/bin/script"), &child, true);
        script.args(["-q", "/dev/null"]).arg(&exe).env("TERM", term);
        if plain {
            script.arg("--plain");
        }
        script.arg("--version");
        if no_color {
            script.env("NO_COLOR", "1");
        }
        let result = script.output()?;
        assert!(result.status.success());
        let terminal = String::from_utf8(result.stdout)?.replace("\r\n", "\n");
        assert_eq!(
            terminal.contains("\x1b[91;1;5m[Credential Routing]\x1b[0m"),
            colored && !plain,
            "{terminal:?}"
        );
        assert_eq!(
            terminal.contains("\x1b[91;1m[Credential Routing]\x1b[0m"),
            colored && plain,
            "{terminal:?}"
        );
        assert_eq!(terminal.contains('\x1b'), colored);
        assert_eq!(terminal.matches(banner).count(), 1);
        assert!(terminal.find(banner) < terminal.find("gpm 0."));
        assert!(terminal.contains("\n\ngpm 0."), "{terminal:?}");
        assert!(!terminal.contains("sentinel-helper-do-not-print"));
    }

    #[cfg(target_os = "macos")]
    for (rows, keys) in [("24", "\r"), ("12", "\x1bOQ\r\r")] {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            process::Stdio,
        };

        let enter = "\x1b[?1049h";
        let leave = "\x1b[?1049l";
        let mut script = with_env(Path::new("/usr/bin/script"), &child, true)
            .args([
                "-q",
                "/dev/null",
                "/bin/sh",
                "-c",
                "stty rows \"$1\" cols 90; shift; exec \"$@\"",
                "sh",
                rows,
            ])
            .arg(&exe)
            .arg("check")
            .env("NO_COLOR", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut terminal = Vec::new();
        let mut output = BufReader::new(script.stdout.take().unwrap());
        while !terminal.ends_with(enter.as_bytes()) {
            assert_ne!(output.read_until(b'h', &mut terminal)?, 0, "{terminal:?}");
        }
        script.stdin.as_mut().unwrap().write_all(keys.as_bytes())?;
        output.read_to_end(&mut terminal)?;
        assert!(script.wait()?.success());

        let terminal = String::from_utf8(terminal)?;
        let (before, alternate) = terminal.split_once(enter).unwrap();
        let (screen, _) = alternate.split_once(leave).unwrap();

        assert_eq!(before.matches(banner).count(), 1);

        assert!(before.contains(priority_action), "{before:?}");
        assert!(before.contains("Git HTTPS for github.com:"), "{before:?}");
        assert!(screen.contains(banner), "{screen:?}");
        assert!(
            screen.contains("Action:") && screen.contains("Prioritise"),
            "{screen:?}"
        );
        let report = screen.find("Git author identity").expect(screen);
        let warning = screen.find("github.com:").expect(screen);
        assert_eq!(warning < report, rows == "24", "{screen:?}");
        assert!(!terminal.contains("sentinel-helper-do-not-print"));
    }

    #[cfg(target_os = "macos")]
    {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            process::Stdio,
        };

        let mut script = with_env(Path::new("/usr/bin/script"), &personal_repo, true)
            .args([
                "-q",
                "/dev/null",
                "/bin/sh",
                "-c",
                "stty rows 26 cols 100; exec \"$@\"",
                "sh",
            ])
            .arg(&exe)
            .arg("list")
            .env("NO_COLOR", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut terminal = Vec::new();
        let mut output = BufReader::new(script.stdout.take().unwrap());
        while !terminal.ends_with(b"\x1b[?1049h") {
            assert_ne!(output.read_until(b'h', &mut terminal)?, 0, "{terminal:?}");
        }
        script.stdin.as_mut().unwrap().write_all(b"j\r\r\x1b")?;
        output.read_to_end(&mut terminal)?;
        assert!(script.wait()?.success());

        let terminal = String::from_utf8(terminal)?;

        assert!(
            terminal.contains("Profiles: 2 | Folders: 2"),
            "{terminal:?}"
        );
        assert!(terminal.contains("~/personal"), "{terminal:?}");
        assert!(
            terminal.contains("Configured Git HTTPS accounts"),
            "{terminal:?}"
        );
        assert!(terminal.contains("GitHub CLI (gh)"), "{terminal:?}");
        assert!(terminal.contains("personal-login"), "{terminal:?}");
        assert!(!terminal.contains("work-login"), "{terminal:?}");
        assert!(!terminal.contains("sentinel-helper-do-not-print"));
    }
    assert_eq!(fs::read_to_string(&global)?, baseline);
    assert_eq!(fs::read(state.join("manifest.json"))?, manifest);

    git(
        &work_repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.example/org/repo.git",
        ],
    )?;
    let retained = run(&work_repo, &["check"])?;
    assert!(retained.status.success() && retained.stderr.is_empty());
    assert!(String::from_utf8(retained.stdout)?.contains("Existing Git settings"));
    assert!(String::from_utf8(run(&work_repo, &["list"])?.stdout)?.contains("work-login"));

    let unrelated = "[credential \"https://unrelated.example\"]\n\thelper = \"\"\n\thelper = !unrelated-helper\n";
    fs::write(&global, format!("{baseline}{unrelated}"))?;
    assert!(!String::from_utf8(run(&work_repo, &["history"])?.stderr)?.contains(banner));

    let global_override = format!(
        "{baseline}[credential \"https://github.example\"]\n\tusername = unrelated-login\n\thelper = \"\"\n\thelper = !sentinel-enterprise-helper\n"
    );
    fs::write(&global, &global_override)?;
    let result = run(&work_repo, &["check"])?;
    assert!(String::from_utf8(result.stdout)?.contains("Existing Git settings"));
    let warning = String::from_utf8(result.stderr)?;
    assert_eq!(warning.matches(banner).count(), 1);
    assert!(warning.contains("Git HTTPS for github.example: the effective credential username differs from the profile account"));
    assert!(warning.contains("a later credential helper reset removes the profile helper"));
    assert!(warning.contains(".gitconfig"));

    assert_eq!(warning.matches(priority_action).count(), 1);
    for absent in [
        "GitHub CLI for",
        "github.com:",
        "unrelated-login",
        "sentinel-enterprise-helper",
    ] {
        assert!(!warning.contains(absent), "{warning}");
    }
    assert_eq!(fs::read_to_string(&global)?, global_override);

    let restored_helper = format!(
        "{baseline}[credential \"https://github.example\"]\n\thelper = \"\"\n{enterprise_credentials}"
    );
    fs::write(&global, restored_helper)?;
    assert!(!String::from_utf8(run(&work_repo, &["history"])?.stderr)?.contains(banner));

    fs::write(&global, &baseline)?;
    let enterprise_key = "credential.https://github.example.helper";
    git(
        &work_repo,
        &["config", "--local", "--add", enterprise_key, ""],
    )?;
    let local_warning = String::from_utf8(run(&work_repo, &["history"])?.stderr)?;
    assert!(local_warning.contains("later credential helper reset removes the profile helper"));
    assert!(local_warning.contains("gpm setup --preview"));
    assert!(!local_warning.contains(priority_action));
    git(
        &work_repo,
        &["config", "--local", "--unset-all", enterprise_key],
    )?;

    git(
        &work_repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/org/repo.git",
        ],
    )?;

    fs::write(&global, format!("{baseline}{reset}"))?;
    let overridden = String::from_utf8(run(&personal_repo, &["check"])?.stderr)?;
    assert!(overridden.contains("later credential helper reset removes the enrolled helper"));
    fs::write(&global, &baseline)?;
    let local_key = "credential.https://github.com/org/repo.git.helper";
    git(&personal_repo, &["config", "--add", local_key, ""])?;
    let path_reset = String::from_utf8(run(&personal_repo, &["check"])?.stderr)?;
    assert!(path_reset.contains("later credential helper reset removes the enrolled helper"));
    assert!(path_reset.contains(".git/config"));
    git(&personal_repo, &["config", "--unset-all", local_key])?;

    let username_key = "credential.https://different-login@github.com/org/repo.git.helper";
    git(&personal_repo, &["config", "--add", username_key, ""])?;
    assert!(run(&personal_repo, &["history"])?.stderr.is_empty());
    git(
        &personal_repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://different-login@github.com/org/repo.git",
        ],
    )?;
    let scoped = String::from_utf8(run(&personal_repo, &["history"])?.stderr)?;
    assert!(scoped.contains("effective credential username differs"));
    assert!(scoped.contains("later credential helper reset removes the enrolled helper"));
    assert!(!scoped.contains("different-login"));
    git(
        &personal_repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/org/repo.git",
        ],
    )?;
    git(&personal_repo, &["config", "--unset-all", username_key])?;

    let priority = adopted_config.replace(
        "helper = \"\"\n",
        "helper = \"\"\n\thelper = !sentinel-helper-before-enrollment\n",
    );
    fs::write(&adopted, priority)?;
    fs::write(&global, format!("{work_include}{personal_include}"))?;
    let priority = String::from_utf8(run(&work_repo, &["check"])?.stderr)?;
    assert!(priority.contains("not guaranteed: another matching helper can run first"));

    assert!(priority.contains(".gitconfig-work"));
    assert!(!priority.contains("sentinel-helper"));
    fs::write(&adopted, &adopted_config)?;

    fs::write(&global_hosts, "github.com:\n  user: not-work-login\n")?;
    let other =
        String::from_utf8(run(&personal_repo, &["check", work_repo.to_str().unwrap()])?.stderr)?;
    assert!(other.contains("as if run inside the inspected checkout"));
    assert!(other.contains("global (no profile-specific login): the active login differs"));
    assert!(!other.contains("Git HTTPS"));

    assert!(!other.contains(priority_action));
    let bypass = in_checkout(&personal_repo, false).arg("history").output()?;
    assert!(String::from_utf8(bypass.stderr)?.contains("GPM launcher is not first on PATH"));

    let blocked = in_checkout(&personal_repo, true)
        .env("GH_TOKEN", "sentinel-token-hidden")
        .arg("history")
        .output()?;
    let warning = String::from_utf8(blocked.stderr)?;
    assert!(warning.contains("blocked by the GPM launcher. Unset GH_TOKEN"));
    assert!(!warning.contains("sentinel-token"));

    fs::write(&personal_hosts, "{}\n")?;
    let fallback = String::from_utf8(run(&personal_repo, &["history"])?.stderr)?;
    assert!(fallback.contains("global (profile has no local login yet): the active login differs"));

    // This host has an isolated gh login but no enrolled Git credential helper.
    fs::write(&global, &baseline)?;
    git(
        &personal_repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.example/org/repo.git",
        ],
    )?;
    fs::write(
        &personal_hosts,
        "github.example:\n  user: enterprise-personal\n",
    )?;
    fs::write(
        &global_hosts,
        "github.example:\n  user: enterprise-global\n",
    )?;
    let selected = run(&personal_repo, &["history"])?;
    assert!(selected.stderr.is_empty(), "{:?}", selected.stderr);

    let bypass = in_checkout(&personal_repo, false).arg("check").output()?;
    assert!(bypass.status.success());
    let report = String::from_utf8(bypass.stdout)?;
    assert!(report.contains("Config: global (GPM launcher is not first on PATH)"));
    assert!(report.contains("Login for github.example: enterprise-global"));
    let warning = String::from_utf8(bypass.stderr)?;
    assert!(warning.contains("GitHub CLI for github.example"));
    assert!(warning.contains("the active login differs from the profile login"));
    assert!(!warning.contains("Git HTTPS"));
    let explicit = in_checkout(&personal_repo, false)
        .env("GH_CONFIG_DIR", &personal_gh)
        .arg("check")
        .output()?;
    assert!(
        explicit.status.success() && explicit.stderr.is_empty(),
        "{:?}",
        explicit.stderr
    );
    assert!(
        String::from_utf8(explicit.stdout)?
            .contains("Config: profile-specific (selected by environment)")
    );

    fs::write(&global_hosts, "github.com:\n  user: not-work-login\n")?;
    let overridden = in_checkout(&work_repo, true)
        .env("GH_TOKEN", "sentinel-token-hidden")
        .arg("history")
        .output()?;
    let warning = String::from_utf8(overridden.stderr)?;
    assert!(warning.contains("overridden by GH_TOKEN"));
    assert!(!warning.contains("sentinel-token"));
    assert_eq!(fs::read(state.join("manifest.json"))?, manifest);
    assert_eq!(fs::read_to_string(adopted)?, adopted_config);
    Ok(())
}
