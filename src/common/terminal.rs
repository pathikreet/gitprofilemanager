use std::{
    env,
    io::{self, IsTerminal},
};

use anyhow::{Result, ensure};
use dialoguer::{Confirm, Input, Select};

pub fn stderr_supports_color() -> bool {
    io::stderr().is_terminal()
        && env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
        && env::var_os("TERM").is_some_and(|term| !term.is_empty() && term != "dumb")
}

pub fn require() -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "This operation requires an interactive terminal. Use --preview to inspect without making changes."
    );
    Ok(())
}

pub fn confirm(question: &str) -> Result<bool> {
    Ok(Confirm::new()
        .with_prompt(question)
        .default(false)
        .interact()?)
}

pub fn input(question: &str, default: &str) -> Result<String> {
    validated_input(question, default, |_| Ok(()))
}

pub fn validated_input(
    question: &str,
    default: &str,
    validate: impl Fn(&str) -> Result<()>,
) -> Result<String> {

    prompt_input(question, default, true, validate)
}

pub fn required_input(
    question: &str,
    default: &str,
    validate: impl Fn(&str) -> Result<()>,
) -> Result<String> {
    prompt_input(question, default, false, validate)
}

fn prompt_input(
    question: &str,
    default: &str,
    allow_empty: bool,
    validate: impl Fn(&str) -> Result<()>,
) -> Result<String> {
    let input = Input::<String>::new()
        .with_prompt(question)
        .allow_empty(allow_empty)
        .validate_with(|value: &String| validate(value.trim()));
    Ok(if default.is_empty() {
        input.interact_text()?
    } else {
        input.default(default.to_owned()).interact_text()?
    }
    .trim()
    .to_owned())
}

pub fn choice(question: &str, options: &[&str]) -> Result<usize> {
    choice_at(question, options, 0)
}

pub fn choice_at(question: &str, options: &[impl ToString], default: usize) -> Result<usize> {
    Ok(Select::new()
        .with_prompt(question)
        .items(options)
        .default(default)
        .interact()?)
}

pub fn on_path(exe: &std::path::Path) -> bool {
    super::process::which(env!("CARGO_BIN_NAME"))
        .is_some_and(|found| found.canonicalize().is_ok_and(|found| found == exe))
}

pub fn show_path_help(exe: &std::path::Path) -> Result<()> {
    use super::{paths, process};

    let bin = exe
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Executable has no parent directory."))?;
    let directory = paths::text(bin)?;
    println!("\nPATH help for this terminal");
    if on_path(exe) {
        println!("  This copy of gpm is already on PATH; no change is needed.");
    } else {
        println!("  PATH does not select this copy of gpm.");
    }
    println!("  Running executable: {}", paths::text(exe)?);
    if directory.contains(':') || !bin.ends_with("bin") {
        println!("  Install gpm in a stable bin directory without ':' before adding it to PATH.");
        return Ok(());
    }

    println!("  If needed, copy these lines into your open zsh, bash, or sh shell:");
    println!(
        r#"    export PATH={}${{PATH:+":$PATH"}}"#,
        process::shell_word(directory)
    );
    println!("    command -v gpm");
    println!("  The macOS package needs no startup-file changes in standard new login shells.");
    println!(
        "  If a new terminal still cannot find gpm, add that export after the last PATH assignment:"
    );
    println!("    zsh: ~/.zshrc, or $ZDOTDIR/.zshrc if ZDOTDIR is set");
    println!("    bash login: ~/.bash_profile (or ~/.bash_login or ~/.profile if used instead)");
    println!("    bash non-login: ~/.bashrc");
    println!("    sh login: ~/.profile");

    println!(
        "  These instructions are for locating gpm itself. Setup asks separately before enabling profile-aware gh.\n"
    );
    Ok(())
}
