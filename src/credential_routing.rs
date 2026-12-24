use std::{
    env,
    fmt::Write,
    io::{self, IsTerminal},
    path::Path,
};

use ratatui::text::Line;

use crate::{
    common::{
        git::{CredentialSetting, Git},
        paths::Paths,
        terminal,
    },
    gh_cli,
    profiles::{Method, validate_host},
    setup::{GIT_PROFILE_PRIORITY, PRIORITISE_PROFILE_SETTINGS},
    state::Store,
};

pub const HEADING: &str = "[Credential Routing]";

pub fn warn(findings: &[String], plain: bool) {
    if findings.is_empty() {
        return;
    }

    let color = terminal::stderr_supports_color();

    let columns = io::stderr().is_terminal().then(|| {
        crossterm::terminal::size()
            .ok()
            .filter(|(columns, _)| *columns > 1)
            .map_or(80, |(columns, _)| (columns - 1).min(100))
    });

    eprint!(
        "{}",
        banner(findings, color, !plain, columns.map(usize::from))
    );
}

fn banner(findings: &[String], color: bool, blink: bool, columns: Option<usize>) -> String {
    let width = columns.unwrap_or(72);
    let (heading, border, reset) = if color {
        (
            if blink { "\x1b[91;1;5m" } else { "\x1b[91;1m" },
            "\x1b[91m",
            "\x1b[0m",
        )
    } else {
        ("", "", "")
    };
    let top_rule = "-".repeat(width.saturating_sub(HEADING.len() + 1));
    let mut output = format!("{heading}{HEADING}{reset} {border}{top_rule}{reset}\n");
    for (index, finding) in findings.iter().enumerate() {
        if index != 0 {
            let _ = writeln!(output, "{border}|{reset}");
        }
        let body_width = columns.map(|width| width.saturating_sub(2).max(1));
        let mut start = 0;
        if let Some(body_width) = body_width {
            let mut end = 0;
            for word in finding.split_inclusive(' ') {
                let next = end + word.len();
                if end > start && Line::raw(finding[start..next].trim_end()).width() > body_width {
                    let _ = writeln!(
                        output,
                        "{border}|{reset} {}",
                        finding[start..end].trim_end()
                    );
                    start = end;
                }
                end = next;
            }
        }
        let _ = writeln!(output, "{border}|{reset} {}", finding[start..].trim_end());
    }
    let _ = writeln!(output, "{border}{}{reset}\n", "-".repeat(width));
    output
}

pub fn assess(state: Option<&Path>, target: Option<&Path>) -> Vec<String> {
    let (Ok(paths), Ok(git), Ok(cwd)) = (Paths::resolve(state), Git::find(), env::current_dir())
    else {
        return Vec::new();
    };
    let Ok(repository) = paths.user_path(target.unwrap_or(&cwd)) else {
        return Vec::new();
    };
    let Ok(gitdir) = git.repository(&repository) else {
        return Vec::new();
    };

    let Ok(store) = Store::load(&paths) else {
        return Vec::new();
    };
    let Some(revision) = store.revisions().next_back() else {
        return Vec::new();
    };
    let profiles = &revision.profiles;
    let routes = profiles.matching_routes(&gitdir);

    let Some((profile, _, _)) = routes.last() else {
        return Vec::new();
    };
    let retained = routes
        .iter()
        .rev()
        .find_map(|(_, root, _)| profiles.adopted.get(*root));
    let has_enrollments = routes.iter().any(|(_, _, route)| {
        route
            .accounts
            .values()
            .any(|account| account.method != Method::Existing)
    });
    if retained.is_none() && !has_enrollments && !profiles.entries[*profile].gh_isolated {
        return Vec::new();
    }

    let url = match git.origin(&repository) {
        Ok(Some(url)) => url,
        Ok(None) => return Vec::new(),
        Err(_) => return vec![
            "Git HTTPS: could not resolve the checkout's origin to verify profile credential routing.".into(),
        ],
    };
    let Some((host, url_login)) = https_context(&url) else {
        return Vec::new();
    };
    let enrolled = routes
        .iter()
        .rev()
        .find_map(|&(name, _, route)| route.accounts.get(host).map(|account| (name, account)))
        .filter(|(_, account)| account.method != Method::Existing);

    let git_intent = if let Some((name, account)) = enrolled {
        let gh_dir = profiles.entries[name].gh_dir(&paths, name);
        Some(
            account
                .method
                .config_helper(&paths.exe, host, &account.user, gh_dir.as_deref())
                .map(|helper| GitIntent {
                    helper,
                    username: Some(account.user.clone()),
                    source: "enrolled",
                }),
        )
    } else {
        retained.map(|adopted| {
            git.profile_credentials(&repository, &url, &adopted.file)
                .map(|settings| {
                    let profile = GitSelection::read(&settings, None);
                    GitIntent {
                        helper: profile.helpers.first().map(|setting| setting.value.clone()),
                        username: profile.username.map(|setting| setting.value.clone()),
                        source: "profile",
                    }
                })
        })
    };

    let mut findings = Vec::new();
    if let Some(intent) = git_intent {
        let (reasons, global_override) = match intent.and_then(|intent| {
            if intent.helper.is_none() && intent.username.is_none() {
                return Ok((Vec::new(), false));
            }
            let settings = git.credentials(&repository, &url)?;
            Ok(intent.findings(&settings, url_login, &paths.global))
        }) {
            Ok(result) => result,
            Err(_) => (
                vec!["could not compare profile credential settings with the effective Git configuration.".into()],
                false,
            ),
        };
        let can_prioritise = global_override && retained.is_some_and(|rule| rule.in_place);
        let review = if can_prioritise {
            ""
        } else {
            " Run `gpm setup --preview` to review Git configuration."
        };
        findings.extend(
            reasons
                .into_iter()
                .map(|reason| format!("Git HTTPS for {host}: {reason}{review}")),
        );
        if can_prioritise {
            findings.push(format!(
                "Action: `gpm setup` > {GIT_PROFILE_PRIORITY} > {PRIORITISE_PROFILE_SETTINGS}. Review and apply."
            ));
        }
    }

    let gh_intent =
        if let Some((_, account)) = enrolled.filter(|(_, account)| account.method == Method::Gh) {
            Ok(Some((account.user.clone(), "enrolled account")))
        } else {
            gh_cli::profile_login(&paths, profiles, &repository, host)
                .map(|login| login.map(|login| (login, "profile login")))
        };
    let reason = match gh_intent.and_then(|intent| {
        let Some((expected, source)) = intent else {
            return Ok(None);
        };
        let selected = gh_cli::checkout_account(&paths, profiles, &repository, host)?;
        let config = selected.config.unwrap_or("unknown config");
        Ok(match (selected.login, selected.unavailable) {
            (_, Some(reason)) => Some(format!("{config}: {source} cannot be guaranteed; {reason}")),
            (None, None) => Some(format!("{config}: no active login for this host.")),
            (Some(login), None) if !login.eq_ignore_ascii_case(&expected) => {
                Some(format!("{config}: the active login differs from the {source}."))
            }
            _ if selected.launcher_bypassed => Some(format!(
                "{config}: profile-specific routing is bypassed even though the current login matches."
            )),
            _ => None,
        })
    }) {
            Ok(reason) => reason,
            Err(_) => Some("could not verify the GitHub CLI configuration or active login.".into()),
    };
    if let Some(reason) = reason {
        let context = if target.is_some() && repository != cwd {
            " (as if run inside the inspected checkout)"
        } else {
            ""
        };
        findings.push(format!(
            "GitHub CLI for {host}{context}: {reason} In the checkout, verify with `type -a gh` and `gh auth status --hostname {host}`."
        ));
    }
    findings
}

struct GitIntent {
    helper: Option<String>,
    username: Option<String>,
    source: &'static str,
}

impl GitIntent {
    fn findings(
        &self,
        settings: &[CredentialSetting],
        url_login: Option<&str>,
        global: &Path,
    ) -> (Vec<String>, bool) {
        let live = GitSelection::read(settings, self.helper.as_deref());
        let mut findings = Vec::new();
        let mut global_override = false;

        let is_global =
            |origin: &str| safe_file_origin(origin).is_some_and(|path| Path::new(path) == global);
        let effective_username =
            url_login.or_else(|| live.username.map(|entry| entry.value.as_str()));
        if self
            .username
            .as_deref()
            .zip(effective_username)
            .is_some_and(|(expected, actual)| !actual.eq_ignore_ascii_case(expected))
        {
            let source = if url_login.is_some() {
                Some("from the origin URL")
            } else {
                global_override |= live.username.is_some_and(|entry| is_global(&entry.origin));
                live.username
                    .and_then(|entry| safe_file_origin(&entry.origin))
            };
            let source = source.map_or_else(String::new, |source| format!(" ({source})"));
            findings.push(format!(
                "the effective credential username differs from the {} account{source}.",
                self.source
            ));
        } else if self.helper.is_none() && self.username.is_some() && effective_username.is_none() {
            findings.push(format!(
                "the {} credential username is not in the effective Git configuration.",
                self.source
            ));
        }

        if let Some(expected) = &self.helper
            && !live
                .helpers
                .first()
                .is_some_and(|entry| entry.value == *expected)
        {
            let (reason, origin) = if live.helpers.iter().any(|entry| entry.value == *expected) {
                (
                    format!(
                        "the {} helper is not guaranteed: another matching helper can run first",
                        self.source
                    ),
                    live.helpers.first().map(|entry| entry.origin.as_str()),
                )
            } else if let Some(reset) = live.reset {
                global_override |= is_global(reset);
                (
                    format!(
                        "a later credential helper reset removes the {} helper",
                        self.source
                    ),
                    Some(reset),
                )
            } else {
                (
                    format!(
                        "the {} helper is not in the effective Git helper chain",
                        self.source
                    ),
                    None,
                )
            };
            let source = origin
                .and_then(safe_file_origin)
                .map_or_else(String::new, |path| format!(" ({path})"));
            findings.push(format!("{reason}{source}."));
        }
        (findings, global_override)
    }
}

#[derive(Default)]
struct GitSelection<'a> {
    helpers: Vec<&'a CredentialSetting>,
    username: Option<&'a CredentialSetting>,
    reset: Option<&'a str>,
}

impl<'a> GitSelection<'a> {
    fn read(settings: &'a [CredentialSetting], expected_helper: Option<&str>) -> Self {
        let mut selected = Self::default();
        for setting in settings {
            if setting.username {
                selected.username = Some(setting);
            } else if setting.value.is_empty() {
                if selected
                    .helpers
                    .iter()
                    .any(|entry| Some(entry.value.as_str()) == expected_helper)
                {
                    selected.reset = Some(&setting.origin);
                }
                selected.helpers.clear();
            } else {
                selected.helpers.push(setting);
            }
        }
        selected
    }
}

fn safe_file_origin(origin: &str) -> Option<&str> {
    origin
        .strip_prefix("file:")
        .filter(|path| !path.chars().any(char::is_control))
}

fn https_context(url: &str) -> Option<(&str, Option<&str>)> {
    if let Ok(host) = crate::profiles::https_host(url) {
        return Some((host, None));
    }
    let (authority, path) = url.strip_prefix("https://")?.split_once('/')?;
    let (login, host) = authority.split_once('@')?;
    if login.is_empty()
        || !login
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        || path.is_empty()
        || url.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || url.contains(['?', '#', '\\'])
    {
        return None;
    }
    validate_host(host).ok()?;
    Some((host, Some(login)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_banner_wraps_findings_without_losing_their_separation() {

        let rendered = banner(
            &[
                "Git HTTPS: another helper can run first.".into(),
                "GitHub CLI: verify the selected login.".into(),
            ],
            false,
            false,
            Some(26),
        );
        assert!(rendered.lines().all(|line| Line::raw(line).width() <= 26));
        assert!(rendered.contains("| Git HTTPS: another\n| helper can run first.\n|\n| GitHub CLI: verify the\n| selected login.\n"));
        assert!(rendered.ends_with("\n\n"));
    }
}
