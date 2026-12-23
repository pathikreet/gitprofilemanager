mod adopt;
mod app;
mod auth;
mod common;

mod gh_cli;

mod install_path;
mod profiles;

mod reconcile;
mod repositories;

mod setup;
mod state;

mod state_location;

mod uninstall;

use std::{io::Write, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = env!("CARGO_BIN_NAME"), version, about, disable_version_flag = true)]
struct Cli {
    /// Print version.
    #[arg(short = 'v', short_alias = 'V', long, action = clap::ArgAction::Version)]
    version: Option<bool>,
    /// Stable, private state location (required when running from a build directory).
    #[arg(long, global = true, env = "GITPROFILEMANAGER_STATE_DIR")]
    state_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {

    /// Inspect Git and configure one or more profiles in a setup tree.
    Setup {
        /// Profile to stage when opening the setup tree.
        #[arg(long, default_value = "work")]
        profile: String,

        /// Inspect configuration or preview migration without writing state.
        #[arg(long)]
        preview: bool,

        /// Review layout migration or compatible external changes without opening the wizard.
        #[arg(long, conflicts_with = "profile")]
        migrate: bool,
    },
    /// Supply the setup script to source from the current zsh or bash.
    SetupShell,
    /// List configured profiles and routes without contacting providers.
    List,
    /// Check the selected profile, effective identity, and HTTPS credential routing.
    Check {
        #[arg(default_value = ".")]
        repository: PathBuf,
        /// Explicitly check HTTPS access and verify the configured GitHub Keychain account.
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
    /// Show retained revision numbers.
    History,
    /// Find and select the existing state shared by installed copies.
    State,
    /// Move the selected history's managed helpers to this installation.
    MigrateInstall {
        /// Show which managed references would change without writing them.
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
    if let Some(invoked) = args.next()
        && PathBuf::from(&invoked)
            .file_name()
            .is_some_and(|name| name == "gh")
    {
        return report(gh_cli::launch(&invoked, &args.collect::<Vec<_>>()));
    }

    let cli = Cli::parse();
    let result = match cli.command {

        Operation::SetupShell => std::io::stdout()
            .write_all(include_bytes!("../scripts/setup-shell.sh"))
            .map_err(Into::into),

        Operation::CredentialHelper {
            host,
            user,
            action,
            gh_config_dir,
        } => auth::credential(&host, &user, &action, gh_config_dir.as_deref()),

        Operation::State => state_location::choose(cli.state_dir.as_deref()),

        Operation::AddToPath { yes, login_shell } => {
            install_path::configure(yes, login_shell.as_deref())
        }
        operation => common::paths::Paths::resolve(cli.state_dir.as_deref())
            .and_then(|paths| app::run(&paths, operation)),
    };

    report(result)
}

fn report(result: anyhow::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {

            eprintln!("{}: {error:#}", env!("CARGO_BIN_NAME"));
            ExitCode::FAILURE
        }
    }
}

