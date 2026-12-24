use std::{
    fmt::Display,
    io::{self, IsTerminal},
};

use anyhow::{Result, ensure};
use crossterm::style::{Attribute, Color, ContentStyle, StyledContent};

pub fn stderr_supports_color() -> bool {
    io::stderr().is_terminal() && color_enabled()
}

pub fn stdout_supports_color() -> bool {
    io::stdout().is_terminal() && color_enabled()
}

fn color_enabled() -> bool {
    std::env::var_os("TERM").is_some_and(|term| !term.is_empty() && term != "dumb")
        && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
}

pub enum Tone {
    Heading,
    Success,
    Warning,
    Error,
}

impl Tone {
    pub fn stdout<T: Display>(self, text: T) -> StyledContent<T> {
        self.style(stdout_supports_color()).apply(text)
    }

    pub fn stderr<T: Display>(self, text: T) -> StyledContent<T> {
        self.style(stderr_supports_color()).apply(text)
    }

    fn style(self, enabled: bool) -> ContentStyle {
        let mut style = ContentStyle::new();
        if enabled {
            style.foreground_color = Some(match self {
                Self::Heading => Color::Cyan,
                Self::Success => Color::Green,
                Self::Warning => Color::Yellow,
                Self::Error => Color::Red,
            });
            style.attributes.set(Attribute::Bold);
        }
        style
    }
}

pub fn require() -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "This operation requires an interactive terminal. Use --preview to inspect without making changes."
    );
    Ok(())
}

pub fn on_path(exe: &std::path::Path) -> bool {
    super::process::which(env!("CARGO_BIN_NAME"))
        .is_some_and(|found| found.canonicalize().is_ok_and(|found| found == exe))
}

pub fn path_help(exe: &std::path::Path) -> Result<String> {
    use super::{paths, process};

    let bin = exe
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Executable has no parent directory."))?;
    let directory = paths::text(bin)?;
    let status = if on_path(exe) {
        "This copy of gpm is already on PATH; no change is needed."
    } else {
        "PATH does not select this copy of gpm."
    };
    let mut lines = vec![
        status.to_owned(),
        format!("Running executable: {}", paths::text(exe)?),
        String::new(),
    ];
    if directory.contains(':') || !bin.ends_with("bin") {
        lines.push(
            "Install gpm in a stable bin directory without ':' before adding it to PATH.".into(),
        );
    } else {
        let word = process::shell_word(directory);
        lines.extend([
            "If needed, copy these lines into your open zsh, bash, or sh shell:".into(),
            format!(r#"  case ":$PATH:" in *:{word}:*) ;; *) export PATH={word}${{PATH:+":$PATH"}} ;; esac"#),
            "  type -a gpm".into(),
            String::new(),
            "For the official per-user install, run \"$HOME/.local/bin/gpm\" add-to-path from zsh or Bash to update future terminals.".into(),
            "For a manual install elsewhere, add the guarded line to your shell startup file.".into(),
            "These instructions are for locating gpm itself. Setup asks separately before enabling profile-aware gh.".into(),
        ]);
    }
    Ok(lines.join("\n"))
}
