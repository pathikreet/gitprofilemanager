mod adopt;
mod app;
mod auth;
mod common;

mod credential_routing;
mod gh_cli;

mod install_path;
mod profiles;

mod reconcile;
mod repositories;

mod setup;

mod state;
mod state_location;
mod ui;
mod uninstall;

use std::{io::Write, path::PathBuf, process::ExitCode};

use clap::{
    ColorChoice, CommandFactory, FromArgMatches, Parser, Subcommand,
    builder::styling::{AnsiColor, Styles},
    error::ErrorKind,
};

use common::terminal::{self, Tone};

#[derive(Parser)]
#[command(name = env!("CARGO_BIN_NAME"), version, about, disable_version_flag = true)]
#[command(
    styles = Styles::styled()
        .header(AnsiColor::Cyan.on_default().bold())
        .usage(AnsiColor::Cyan.on_default().bold())
        .literal(AnsiColor::Cyan.on_default())
)]
struct Cli {
    /// Print version.
    #[arg(short = 'v', short_alias = 'V', long, action = clap::ArgAction::Version)]
    version: Option<bool>,
    /// Stable, private state location (required when running from a build directory).
    #[arg(long, global = true, env = "GITPROFILEMANAGER_STATE_DIR")]
    state_dir: Option<PathBuf>,

    /// Use plain output and numbered prompts instead of full-screen views.
    #[arg(long, global = true)]
    plain: bool,

    /// Allow plaintext gh hosts.yml token files (requires mode 0600). STRONGLY DISCOURAGED in non-headless environments; prefer the OS keyring.
    #[arg(long, global = true)]
    allow_insecure_gh_token_file: bool,

    #[command(subcommand)]
    command: Operation,
}

const ALLOW_INSECURE_GH_TOKEN_FILE_HELP: &str = "Allow plaintext gh hosts.yml token files (requires mode 0600). STRONGLY DISCOURAGED in non-headless environments; prefer the OS keyring.";

fn cli_command(color: ColorChoice) -> clap::Command {
    let help = if color == ColorChoice::Never {
        ALLOW_INSECURE_GH_TOKEN_FILE_HELP.to_owned()
    } else {
        format!("\x1b[1;31m{ALLOW_INSECURE_GH_TOKEN_FILE_HELP}\x1b[0m")
    };
    Cli::command()
        .color(color)
        .mut_arg("allow_insecure_gh_token_file", |arg| arg.help(help))
}

#[derive(Subcommand)]
enum Operation {

    /// Inspect Git, open the Getting Started wizard, or edit saved profiles.
    Setup {
        /// Name for a new profile, or the saved profile to open.
        #[arg(long, default_value = "work")]
        profile: String,

        /// Inspect configuration or preview migration without writing state.
        #[arg(long)]
        preview: bool,

        /// Review layout migration or compatible external changes without opening the wizard.
        #[arg(long, conflicts_with = "profile")]
        migrate: bool,
    },

    /// Set up profile-aware GitHub CLI (gh) for zsh or bash (e.g. source <(gpm setup-shell)).
    #[command(
        after_help = r#"Running `gpm setup-shell` alone only prints the script. Source it to start
setup. Once you approve the launcher, `gh` can use the current folder's
profile login or fall back to your global login. No shell restart is needed.

zsh:  source <(gpm setup-shell)
bash: source /dev/fd/3 3<<<"$(gpm setup-shell)""#
    )]
    SetupShell,
    /// List configured profiles and routes without contacting providers.
    List,
    /// Check the selected profile, effective identity, and HTTPS credential routing.
    Check {
        #[arg(default_value = ".")]
        repository: PathBuf,
        /// Explicitly check HTTPS access and verify the configured GitHub credential account.
        #[arg(long)]
        network: bool,
    },
    /// Remove managed profile configuration and optionally move repos to Trash.
    Remove {
        profile: String,
        #[arg(long)]
        preview: bool,
    },
    /// Uninstall this copy of gpm while preserving state, repositories, and credentials.
    Uninstall {
        /// Show what would be removed without uninstalling.
        #[arg(long)]
        preview: bool,
    },
    /// Restore a prior revision or the protected original configuration.
    Rollback {
        #[arg(conflicts_with = "initial")]
        revision: Option<u64>,
        #[arg(long)]
        initial: bool,
        #[arg(long)]
        preview: bool,
    },
    /// Restore the protected original Git configuration without deleting repositories.
    Nuke {
        /// Show what would be restored without changing configuration.
        #[arg(long)]
        preview: bool,
    },

    /// Browse saved Git settings and choose a revision to restore in the terminal.
    History,
    /// Find and select the existing state shared by installed copies.
    State,

    /// Reconnect your Git profiles after moving or switching gpm installations.
    #[command(
        after_help = r#"The installers do this automatically. If you moved or switched copies by
hand, run this command using the new copy's full path. It points managed Git
credential helpers and the profile-aware `gh` launcher to that copy, without
moving your saved profiles, credentials, or rollback history.

Preview first: "$HOME/.local/bin/gpm" migrate-install --preview
To apply, run the same command without --preview."#
    )]
    MigrateInstall {
        /// Preview the switch without changing configuration.
        #[arg(long)]
        preview: bool,
    },
    /// Add the per-user installation directory to your shell PATH if needed.
    #[command(alias = "path")]
    AddToPath {
        /// Apply the PATH update without a separate confirmation.
        #[arg(long)]
        yes: bool,
        #[arg(long, hide = true, requires = "yes")]
        login_shell: Option<PathBuf>,
    },
    /// Inspect or finish an already approved interrupted transaction.
    Recover {
        #[arg(long)]
        preview: bool,
    },
    /// Clone using the profile for the destination directory.
    Clone { url: String, destination: PathBuf },
    #[command(hide = true)]
    CredentialHelper {
        host: String,
        user: String,
        action: String,

        #[arg(long)]
        gh_config_dir: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let invoked = args.next().unwrap_or_else(|| env!("CARGO_BIN_NAME").into());
    if PathBuf::from(&invoked)
        .file_name()
        .is_some_and(|name| name == "gh")
    {
        return report(gh_cli::launch(&invoked, &args.collect::<Vec<_>>()));
    }

    let args: Vec<_> = std::iter::once(invoked).chain(args).collect();
    let help_color = if terminal::stdout_supports_color() {
        ColorChoice::Auto
    } else {
        ColorChoice::Never
    };
    let cli = match cli_command(help_color).try_get_matches_from(&args) {
        Ok(matches) => match Cli::from_arg_matches(&matches) {
            Ok(cli) => cli,
            Err(error) => error.with_cmd(&cli_command(ColorChoice::Never)).exit(),
        },
        Err(error) => {
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                warn_before_cli_display(&args);
            }

            let supports_color = if error.use_stderr() {
                terminal::stderr_supports_color()
            } else {
                terminal::stdout_supports_color()
            };
            let color = if supports_color {
                ColorChoice::Auto
            } else {
                ColorChoice::Never
            };
            error.with_cmd(&cli_command(color)).exit();
        }
    };

    if cli.allow_insecure_gh_token_file {
        auth::warn_insecure_token_file();
    }
    let findings = if matches!(cli.command, Operation::CredentialHelper { .. }) {
        Vec::new()
    } else {
        let target = match &cli.command {
            Operation::Check { repository, .. } => Some(repository.as_path()),
            _ => None,
        };
        credential_routing::assess(cli.state_dir.as_deref(), target)
    };
    let mut ui_findings = findings.clone();
    if cli.allow_insecure_gh_token_file
        && !matches!(cli.command, Operation::CredentialHelper { .. })
    {
        ui_findings.insert(0, auth::insecure_token_file_warning(auth::is_headless()));
    }
    if !(matches!(cli.command, Operation::Setup { .. })
        && std::env::var_os("GITPROFILEMANAGER_SOURCED_SETUP").is_some())
    {
        credential_routing::warn(&findings, cli.plain);
    }
    let result = match cli.command {
        Operation::SetupShell => std::io::stdout()
            .write_all(include_bytes!("../scripts/setup-shell.sh"))
            .map_err(Into::into),

        Operation::CredentialHelper {
            host,
            user,
            action,
            gh_config_dir,
        } => auth::credential(
            &host,
            &user,
            &action,
            gh_config_dir.as_deref(),
            cli.allow_insecure_gh_token_file,
        ),

        Operation::State => ui::Ui::run(cli.plain, &ui_findings, |ui| {
            state_location::choose(ui, cli.state_dir.as_deref())
        }),
        Operation::AddToPath { yes, login_shell } => ui::Ui::run(cli.plain, &ui_findings, |ui| {
            install_path::configure(ui, yes, login_shell.as_deref())
        }),
        operation => common::paths::Paths::resolve(cli.state_dir.as_deref()).and_then(|paths| {
            app::run(
                &paths,
                operation,
                cli.plain,
                &ui_findings,
                cli.allow_insecure_gh_token_file,
            )
        }),
    };

    report(result)
}

fn warn_before_cli_display(args: &[std::ffi::OsString]) {
    // Recover global options even when clap stops at a help or version flag.
    let args = args.iter().filter(|arg| {
        !matches!(
            arg.to_str(),
            Some("--help" | "-h" | "--version" | "-v" | "-V")
        )
    });
    if let Ok(matches) = Cli::command()
        .disable_help_subcommand(true)
        .ignore_errors(true)
        .subcommand_required(false)
        .try_get_matches_from(args)
    {
        if matches.get_flag("allow_insecure_gh_token_file") {
            auth::warn_insecure_token_file();
        }
        if matches.subcommand_name() == Some("credential-helper")
            || (matches.subcommand_name() == Some("setup")
                && std::env::var_os("GITPROFILEMANAGER_SOURCED_SETUP").is_some())
        {
            return;
        }
        let target = matches
            .subcommand_matches("check")
            .and_then(|check| check.get_one::<PathBuf>("repository"));

        let findings = credential_routing::assess(
            matches
                .get_one::<PathBuf>("state_dir")
                .map(PathBuf::as_path),
            target.map(PathBuf::as_path),
        );

        credential_routing::warn(&findings, matches.get_flag("plain"));
    }
}

fn report(result: anyhow::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,

        Err(error) if error.is::<ui::Cancelled>() => {
            eprintln!("{}", Tone::Warning.stderr("Command canceled."));
            ExitCode::from(130)
        }
        Err(error) => {
            eprintln!(
                "{} {error:#}",
                Tone::Error.stderr(concat!(env!("CARGO_BIN_NAME"), ":"))
            );
            ExitCode::FAILURE
        }
    }
}
