use std::{
    env, fmt,
    io::{self, IsTerminal, Write},
};

use anyhow::{Context, Result, ensure};
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};

use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, List, ListItem, ListState, Padding, Paragraph, Wrap},
};
use ratatui_textarea::{CursorMove, TextArea};

use crate::{
    common::terminal::{Tone, stderr_supports_color},
    credential_routing::HEADING,
};

#[derive(Debug)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("Command canceled")
    }
}

impl std::error::Error for Cancelled {}

pub struct Row {
    pub label: String,
    pub detail: String,
    pub section: Option<&'static str>,
    pub parent: Option<usize>,
    pub expanded: Option<bool>,
}

impl Row {
    pub fn new(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            section: None,
            parent: None,
            expanded: None,
        }
    }

    fn line(&self) -> String {
        let indent = if self.parent.is_some() { "    " } else { "" };
        let marker = match self.expanded {
            Some(false) => "+ ",
            Some(true) => "- ",
            None => "  ",
        };
        format!("{indent}{marker}{}", display(&self.label))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Selection {
    Open(usize),
    Fold(usize),
    Back,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuLayout {
    Choices,
    Review,
    SetupTree,
    ProfileTree,

    History,
}

impl MenuLayout {
    fn is_tree(self) -> bool {
        matches!(self, Self::SetupTree | Self::ProfileTree)
    }
}

type Screen = Terminal<CrosstermBackend<io::Stderr>>;

struct Session {
    screen: Screen,
    active: bool,
}

impl Session {
    fn start() -> Result<Self> {
        let mut session = Self {
            screen: Terminal::new(CrosstermBackend::new(io::stderr()))?,
            active: false,
        };

        terminal::enable_raw_mode().context("Enable terminal input")?;
        session.active = true;
        execute!(
            session.screen.backend_mut(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            Clear(ClearType::All)
        )
        .context("Open terminal screen")?;
        session.screen.hide_cursor()?;
        Ok(session)
    }

    fn restore(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        let raw = terminal::disable_raw_mode();
        let screen = execute!(
            self.screen.backend_mut(),
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let cursor = self.screen.show_cursor();
        let result = raw.and(screen).and(cursor);
        self.active = result.is_err();
        result
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!(
                "{}: {error}",
                Tone::Error.stderr("Could not restore the terminal")
            );
        }
    }
}

pub struct Ui {
    session: Option<Session>,

    interactive: bool,
    fullscreen: bool,
    chrome: Chrome,
}

impl Ui {
    pub fn run<T>(
        plain: bool,
        findings: &[String],
        action: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let interactive =
            io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal();
        let fullscreen = !plain
            && interactive
            && env::var_os("TERM").is_some_and(|term| !term.is_empty() && term != "dumb");
        let mut ui = Self {
            session: None,
            interactive,
            fullscreen,
            chrome: Chrome::new(fullscreen && stderr_supports_color(), findings),
        };
        let result = action(&mut ui);
        ui.suspend()?;
        result
    }

    fn start(&mut self) -> Result<()> {
        if self.fullscreen && self.session.is_none() {
            self.session = Some(Session::start()?);
        }
        Ok(())
    }

    pub fn suspend(&mut self) -> Result<()> {
        if let Some(mut session) = self.session.take() {
            session.restore().context("Restore the terminal")?;
        }
        Ok(())
    }

    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen
    }

    pub fn is_interactive(&self) -> bool {
        self.interactive
    }

    pub fn report(&mut self, title: &str, lines: &[String], warnings: &[String]) -> Result<()> {
        if self.fullscreen {
            let body = warnings
                .iter()
                .chain(lines)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n");

            match self.document(title, &body, false) {
                Err(error) if !error.is::<Cancelled>() => return Err(error),
                _ => {}
            }
        } else {
            for warning in warnings {
                eprintln!("{}", Tone::Warning.stderr(warning));
            }
            let mut first = true;
            for line in lines {
                if first && !line.trim().is_empty() {
                    println!("{}", Tone::Heading.stdout(line));
                    first = false;
                } else {
                    println!("{line}");
                }
            }
        }
        Ok(())
    }

    pub fn sectioned_report(
        &mut self,
        title: &str,
        sections: &[(impl AsRef<str>, Vec<String>)],
        warnings: &[String],
    ) -> Result<()> {
        if !self.fullscreen {
            for warning in warnings {
                eprintln!("{}", Tone::Warning.stderr(display(warning)));
            }
            for (index, (heading, lines)) in sections
                .iter()
                .filter(|(_, lines)| !lines.is_empty())
                .enumerate()
            {
                if index > 0 {
                    println!();
                }

                println!("{}", Tone::Heading.stdout(display(heading.as_ref())));
                for line in lines {
                    println!("  {}", display(line));
                }
            }
            return Ok(());
        }

        let body = sectioned_text(sections, warnings, self.chrome.accent);
        match self.show_document(title, body, false) {
            Err(error) if !error.is::<Cancelled>() => Err(error),
            _ => Ok(()),
        }
    }

    pub fn review_sections(
        &mut self,
        title: &str,
        sections: &[(&str, Vec<String>)],
    ) -> Result<bool> {
        let body = sectioned_text(sections, &[], self.chrome.accent);
        self.show_document(title, body, true)
    }

    pub fn review(
        &mut self,
        title: &str,
        lines: &[String],
        question: &str,
        action: &str,
    ) -> Result<bool> {
        if self.fullscreen {
            if !self.document(title, &lines.join("\n"), true)? {
                return Ok(false);
            }
        } else {
            self.report(title, lines, &[])?;
        }
        self.confirm(question, "", action)
    }

    pub fn choose(
        &mut self,
        title: &str,
        labels: &[impl AsRef<str>],
        initial: usize,
    ) -> Result<Option<usize>> {
        let rows: Vec<_> = labels
            .iter()
            .map(|label| Row::new(label.as_ref(), ""))
            .collect();

        match self.menu(title, "", &rows, initial, MenuLayout::Choices)? {
            Selection::Open(index) => Ok(Some(index)),
            Selection::Back => Ok(None),
            Selection::Fold(_) => unreachable!("a menu without branches cannot fold"),
        }
    }

    pub fn menu(
        &mut self,
        title: &str,
        subtitle: &str,
        rows: &[Row],
        initial: usize,
        layout: MenuLayout,
    ) -> Result<Selection> {
        crate::common::terminal::require()?;
        self.start()?;
        ensure!(!rows.is_empty(), "No choices available in {title}");
        let mut index = initial.min(rows.len() - 1);
        let mut state = ListState::default();
        let tree = layout.is_tree();
        loop {
            if let Some(session) = &mut self.session {
                state.select(Some(index));
                let mut page = 1;
                session.screen.draw(|frame| {
                    page = render_menu(
                        frame,
                        &self.chrome,
                        title,
                        subtitle,
                        rows,
                        &mut state,
                        layout,
                    );
                })?;
                let Some(Event::Key(key)) = session.next_event(&self.chrome)? else {
                    continue;
                };
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => index = index.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => index = (index + 1).min(rows.len() - 1),
                    KeyCode::Home => index = 0,
                    KeyCode::End => index = rows.len() - 1,
                    KeyCode::PageUp => index = index.saturating_sub(page),
                    KeyCode::PageDown => index = index.saturating_add(page).min(rows.len() - 1),
                    KeyCode::Left if tree => {
                        if let Some(parent) = rows[index].parent {
                            index = parent;
                        } else if rows[index].expanded == Some(true) {
                            return Ok(Selection::Fold(index));
                        }
                    }

                    KeyCode::Enter | KeyCode::Right => {
                        if rows[index].expanded == Some(true) {
                            if rows
                                .get(index + 1)
                                .is_some_and(|child| child.parent == Some(index))
                            {
                                index += 1;
                            }
                        } else if key.code == KeyCode::Enter || rows[index].expanded.is_some() {
                            return Ok(Selection::Open(index));
                        }
                    }
                    KeyCode::Esc => return Ok(Selection::Back),
                    KeyCode::Char('?') => {
                        let row = &rows[index];
                        self.document(
                            "Selection details",
                            &format!("{title}\n{subtitle}\n\n{}\n{}", row.label, row.detail),
                            false,
                        )?;
                    }
                    _ => {}
                }
            } else {
                eprintln!(
                    "\n{}\n{}",
                    Tone::Heading.stderr(format_args!("Git Profile Manager / {}", display(title))),
                    if tree {
                        display_document(subtitle)
                    } else {
                        display(subtitle)
                    },
                );
                for (i, row) in rows.iter().enumerate() {
                    if let Some(section) = row.section {
                        eprintln!("\n{}", Tone::Heading.stderr(section));
                    }
                    eprintln!(
                        "  {} {}",
                        Tone::Heading.stderr(format_args!("{}.", i + 1)),
                        row.line()
                    );
                    if layout != MenuLayout::Review && !row.detail.is_empty() {
                        eprintln!("     {}", display(&row.detail));
                    }
                }
                if tree {
                    eprintln!("  Select a profile number to expand or collapse its directories.");
                }
                let answer = read_line(&format!(
                    "Select a number [{}], or 0 to go back: ",
                    index + 1
                ))?;
                if answer == "0" {
                    return Ok(Selection::Back);
                }
                if answer.is_empty() {
                    return Ok(plain_selection(rows, index));
                }
                if let Ok(number) = answer.parse::<usize>()
                    && (1..=rows.len()).contains(&number)
                {
                    return Ok(plain_selection(rows, number - 1));
                }
                eprintln!(
                    "{}",
                    Tone::Error.stderr(format_args!("Enter a number from 0 to {}.", rows.len()))
                );
            }
        }
    }

    pub fn input(
        &mut self,
        title: &str,
        prompt: &str,
        default: &str,
        validate: impl Fn(&str) -> Result<()>,
    ) -> Result<Option<String>> {
        crate::common::terminal::require()?;
        self.start()?;
        let mut error = String::new();
        if let Some(session) = &mut self.session {
            let mut field = text_field(default);
            loop {
                session.screen.draw(|frame| {
                    let body = self.chrome.render(
                        frame,
                        title,
                        "Enter Save field  |  Ctrl+U Clear  |  Esc Back",
                    );
                    let [label, input, feedback] = Layout::vertical([
                        Constraint::Length(2),
                        Constraint::Length(3),
                        Constraint::Min(1),
                    ])
                    .areas(body);
                    frame.render_widget(wrapped(prompt), label);
                    frame.render_widget(panel(" Value ", self.chrome.accent), input);
                    frame.render_widget(&field, input.inner(ratatui::layout::Margin::new(1, 1)));
                    if !error.is_empty() {
                        frame.render_widget(wrapped(&error), feedback);
                    }
                })?;
                let Some(event) = session.next_event(&self.chrome)? else {
                    continue;
                };
                match event {
                    Event::Key(KeyEvent {
                        code: KeyCode::Esc, ..
                    }) => return Ok(None),
                    Event::Key(KeyEvent {
                        code: KeyCode::Enter,
                        ..
                    }) => {
                        let text = field.lines()[0].trim();
                        match validate(text) {
                            Ok(()) => return Ok(Some(text.to_owned())),
                            Err(failure) => error = format!("Error: {failure:#}"),
                        }
                    }
                    Event::Key(KeyEvent {
                        code: KeyCode::Char('u'),
                        modifiers: KeyModifiers::CONTROL,
                        ..
                    }) => {
                        field = text_field("");
                    }
                    Event::Key(key) if single_line_key(key) => {
                        field.input(key);
                    }
                    Event::Paste(text) => {
                        if text.chars().any(char::is_control) {
                            error =
                                "Error: Paste a single line without tabs or control characters."
                                    .into();
                        } else {
                            field.insert_str(text);
                        }
                    }
                    _ => {}
                }
            }
        }

        eprintln!(
            "\n{} / {}",
            Tone::Heading.stderr(display(title)),
            display(prompt)
        );
        loop {
            let hint = if default.is_empty() {
                "Enter a value, or :back: ".into()
            } else {
                format!("Enter a value [{}], or :back: ", display(default))
            };
            let value = read_line(&hint)?;
            if value == ":back" {
                return Ok(None);
            }
            let value = if value.is_empty() { default } else { &value };
            match validate(value) {
                Ok(()) => return Ok(Some(value.to_owned())),

                Err(error) => eprintln!(
                    "{} {}",
                    Tone::Error.stderr("Error:"),
                    display(&format!("{error:#}"))
                ),
            }
        }
    }

    pub fn document(&mut self, title: &str, text: &str, review: bool) -> Result<bool> {
        self.show_document(title, Text::raw(display_document(text)), review)
    }

    fn show_document(&mut self, title: &str, text: Text<'_>, review: bool) -> Result<bool> {
        crate::common::terminal::require()?;
        self.start()?;
        let Some(session) = &mut self.session else {
            eprintln!("\n{}\n{text}", Tone::Heading.stderr(display(title)));
            return if review {
                Ok(read_line("Continue to approval? [y/N]: ")?.eq_ignore_ascii_case("y"))
            } else {
                read_line("Press Enter to go back: ")?;
                Ok(false)
            };
        };

        session.show_document(&self.chrome, title, text, review)
    }

    pub fn confirm(&mut self, title: &str, detail: &str, action: &str) -> Result<bool> {
        let rows = [
            Row::new("Go back", "Leave without taking this action."),
            Row::new(action, detail),
        ];

        Ok(self.menu(title, detail, &rows, 0, MenuLayout::Choices)? == Selection::Open(1))
    }
}

impl Session {
    fn next_event(&mut self, chrome: &Chrome) -> Result<Option<Event>> {
        let event = next_event()?;
        if matches!(&event, Event::Key(key) if key.code == KeyCode::F(2))
            && !chrome.findings.lines.is_empty()
        {
            let details_chrome = Chrome {
                accent: chrome.accent,
                ..Chrome::default()
            };
            self.show_document(&details_chrome, HEADING, chrome.findings.clone(), false)?;
            return Ok(None);
        }
        Ok(Some(event))
    }

    fn show_document(
        &mut self,
        chrome: &Chrome,
        title: &str,
        text: Text<'_>,
        review: bool,
    ) -> Result<bool> {
        let mut offset = 0;

        let mut page = 1;
        let footer = if review {
            "Up/Down PgUp/PgDn Scroll  |  Enter Approval  |  Esc Back"
        } else {
            "Up/Down PgUp/PgDn Scroll  |  Enter/Esc Back"
        };
        loop {
            self.screen.draw(|frame| {
                let area = chrome.render(frame, title, footer);
                let block = panel(" Details ", chrome.accent);
                let inner = block.inner(area);
                let body = Paragraph::new(text.clone()).wrap(Wrap { trim: false });
                page = inner.height.saturating_sub(1).max(1);
                let count = body.line_count(inner.width);

                let max = u16::try_from(count.saturating_sub(usize::from(inner.height)))
                    .unwrap_or(u16::MAX);
                offset = offset.min(max);
                let start = usize::from(offset);
                frame.render_widget(
                    body.scroll((offset, 0)).block(
                        block.title_bottom(
                            Line::from(format!(
                                " {}-{} of {} ",
                                (start + 1).min(count),
                                (start + usize::from(inner.height)).min(count),
                                count
                            ))
                            .right_aligned(),
                        ),
                    ),
                    area,
                );
            })?;

            if let Some(Event::Key(key)) = self.next_event(chrome)? {
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => offset = offset.saturating_sub(1),

                    KeyCode::Down | KeyCode::Char('j') => offset = offset.saturating_add(1),
                    KeyCode::PageUp => offset = offset.saturating_sub(page),
                    KeyCode::PageDown => offset = offset.saturating_add(page),
                    KeyCode::Home => offset = 0,
                    KeyCode::End => offset = u16::MAX,
                    KeyCode::Enter => return Ok(review),
                    KeyCode::Esc => return Ok(false),
                    _ => {}
                }
            }
        }
    }
}

fn next_event() -> Result<Event> {
    loop {
        let event = event::read().context("Read terminal input")?;
        if let Event::Key(key) = event {
            if key.kind == KeyEventKind::Release {
                continue;
            }
            if matches!(key.code, KeyCode::Char('c' | 'C'))
                && key.modifiers.contains(KeyModifiers::CONTROL)
            {
                return Err(Cancelled.into());
            }
        }
        return Ok(event);
    }
}

fn single_line_key(key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Char(ch) => {
            !ch.is_control()
                && !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        }
        KeyCode::Left
        | KeyCode::Right
        | KeyCode::Home
        | KeyCode::End
        | KeyCode::Backspace
        | KeyCode::Delete => true,
        _ => false,
    }
}

fn text_field(value: &str) -> TextArea<'static> {
    let mut field = TextArea::from([display(value)]);
    field.set_cursor_line_style(Style::default());
    field.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
    field.move_cursor(CursorMove::End);
    field
}

fn read_line(prompt: &str) -> Result<String> {
    eprint!("{}", Tone::Heading.stderr(prompt));
    io::stderr().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        return Err(Cancelled.into());
    }
    Ok(line.trim().to_owned())
}

fn plain_selection(rows: &[Row], index: usize) -> Selection {
    if rows[index].expanded == Some(true) {
        Selection::Fold(index)
    } else {
        Selection::Open(index)
    }
}

fn sectioned_text(
    sections: &[(impl AsRef<str>, Vec<String>)],
    warnings: &[String],
    accent: Style,
) -> Text<'static> {
    let heading_style = accent.add_modifier(Modifier::BOLD);
    let mut body: Vec<_> = warnings
        .iter()
        .map(|warning| Line::styled(display(warning), heading_style))
        .collect();
    for (heading, lines) in sections.iter().filter(|(_, lines)| !lines.is_empty()) {
        if !body.is_empty() {
            body.push(Line::default());
        }
        body.push(Line::styled(display(heading.as_ref()), heading_style));
        body.extend(
            lines
                .iter()
                .map(|line| Line::raw(format!("  {}", display(line)))),
        );
    }
    Text::from(body)
}

fn display(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            result.extend(ch.escape_default());
        } else {
            result.push(ch);
        }
    }
    result
}

fn display_document(text: &str) -> String {
    text.split('\n').map(display).collect::<Vec<_>>().join("\n")
}

fn wrapped(text: &str) -> Paragraph<'static> {
    Paragraph::new(display(text)).wrap(Wrap { trim: true })
}

fn panel<'a>(title: impl Into<Line<'a>>, accent: Style) -> Block<'a> {
    Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(accent)
        .title(title.into())
}

#[derive(Default)]
struct Chrome {
    accent: Style,
    warning: Style,
    heading: Style,
    findings: Text<'static>,
}

impl Chrome {
    fn new(color: bool, findings: &[String]) -> Self {
        let mut chrome = Self::default();
        chrome.heading = chrome.heading.add_modifier(Modifier::BOLD);
        if color {
            chrome.accent = chrome.accent.fg(Color::Cyan);
            chrome.warning = chrome.warning.fg(Color::LightRed);
            chrome.heading = chrome
                .heading
                .fg(Color::LightRed)
                .add_modifier(Modifier::SLOW_BLINK);
        }
        for finding in findings {
            if !chrome.findings.lines.is_empty() {
                chrome.findings.lines.push(Line::default());
            }
            chrome.findings.lines.push(Line::raw(display(finding)));
        }
        chrome
    }

    fn render(&self, frame: &mut Frame<'_>, title: &str, footer: &str) -> Rect {
        let area = frame.area();
        let footer = wrapped(footer);
        let footer_height =
            (footer.line_count(area.width) as u16).min(area.height.saturating_sub(4));
        let [brand, title_area, mut body, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(footer_height),
        ])
        .areas(area);
        let has_warning = !self.findings.lines.is_empty();
        // Keep enough space for the label, field, and feedback on input screens.
        let banner_budget = body.height.saturating_sub(6);
        if has_warning && banner_budget == 0 {
            frame.render_widget(self.warning_title(brand.width), brand);
        } else {
            frame.render_widget(
                Paragraph::new(" GPM  /  Git Profile Manager")
                    .style(self.accent.add_modifier(Modifier::BOLD)),
                brand,
            );
        }
        frame.render_widget(
            Paragraph::new(display(title)).style(Style::default().add_modifier(Modifier::BOLD)),
            title_area,
        );
        frame.render_widget(footer, keys);

        if has_warning && banner_budget > 0 {
            let details = Paragraph::new(self.findings.clone()).wrap(Wrap { trim: true });
            let block = panel(
                self.warning_title(body.width.saturating_sub(2)),
                self.warning,
            )
            .padding(Padding::horizontal(1));
            let height = details.line_count(block.inner(body).width) + 2;
            if body.width > 4 && height < usize::from(banner_budget) {
                let [banner, _, rest] = Layout::vertical([
                    Constraint::Length(height as u16),
                    Constraint::Length(1),
                    Constraint::Min(6),
                ])
                .areas(body);
                frame.render_widget(details.block(block), banner);
                body = rest;
            } else {
                let [banner, rest] =
                    Layout::vertical([Constraint::Length(1), Constraint::Min(6)]).areas(body);
                frame.render_widget(self.warning_title(banner.width), banner);
                body = rest;
            }
        }
        body
    }

    fn warning_title(&self, width: u16) -> Line<'_> {
        Line::from(vec![
            Span::styled(HEADING, self.heading),
            Span::raw(if usize::from(width) >= HEADING.len() + 11 {
                " F2 Details"
            } else {
                " F2"
            }),
        ])
    }
}

fn render_menu(
    frame: &mut Frame<'_>,
    chrome: &Chrome,
    title: &str,
    subtitle: &str,
    rows: &[Row],
    state: &mut ListState,
    layout: MenuLayout,
) -> usize {
    let tree = layout.is_tree();
    let (footer, list_title, detail_title) = match layout {
        MenuLayout::Choices => (
            "Up/Down Move  |  Enter Select  |  ? Details  |  Esc Back",
            "Choices",
            " Selected ",
        ),
        MenuLayout::Review => (
            "Up/Down Move  |  Enter Open  |  Esc Back",
            "Review sections",
            " Selected ",
        ),
        MenuLayout::SetupTree => (
            "Up/Down Move  |  Enter Open  |  Left/Right Fold/Expand  |  ? Details  |  Esc Back",
            "Setup options",
            " About this choice ",
        ),
        MenuLayout::ProfileTree => (
            "Up/Down Move  |  Enter Open  |  Left/Right Fold/Expand  |  ? Details  |  Esc Exit",
            "Profiles and folders",
            " Saved settings ",
        ),

        MenuLayout::History => (
            "Up/Down Move  |  Enter to Rollback  |  ? Details  |  Esc Exit",
            "Revisions",
            " Revision details ",
        ),
    };
    let accent = chrome.accent;
    let body = chrome.render(frame, title, footer);

    let body = if subtitle.is_empty() || body.height < 6 {
        body
    } else {
        let text = if tree {
            let mut text = Text::from(display_document(subtitle));
            if let Some(next) = text.lines.first_mut() {
                next.style = Style::new().add_modifier(Modifier::BOLD);
            }
            Paragraph::new(text).wrap(Wrap { trim: true })
        } else {
            wrapped(subtitle)
        };
        let height = if tree {
            text.line_count(body.width)
                .min(3)
                .min(usize::from(body.height.saturating_sub(5))) as u16
        } else {
            2
        };
        let [intro, list] =
            Layout::vertical([Constraint::Length(height), Constraint::Min(1)]).areas(body);
        frame.render_widget(text, intro);
        list
    };

    let index = state.selected().unwrap_or(0);
    let row = &rows[index];
    let detail = if row.detail.is_empty() {
        &row.label
    } else {
        &row.detail
    };
    let (list_area, detail_area) = if body.width >= 80 {
        let layout = Layout::horizontal([Constraint::Percentage(58), Constraint::Percentage(42)]);
        let [list, detail] = if tree { layout.spacing(1) } else { layout }.areas(body);
        (list, Some(detail))
    } else if body.height >= 8 {
        let detail_height = if tree && body.height >= 9 { 5 } else { 4 };
        let [list, detail] =
            Layout::vertical([Constraint::Min(4), Constraint::Length(detail_height)]).areas(body);
        (list, Some(detail))
    } else {
        (body, None)
    };
    let list_title = format!(" {list_title}  {}/{} ", index + 1, rows.len());
    let selected_style = Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
    let list = if tree {
        List::new(rows.iter().enumerate().map(|(i, row)| {
            let mut lines = Vec::new();
            if let Some(section) = row.section {
                lines.push(Line::styled(
                    format!("  {section}"),
                    accent.add_modifier(Modifier::BOLD),
                ));
            }
            let prefix = if i == index { "> " } else { "  " };
            lines.push(Line::styled(
                format!("{prefix}{}", row.line()),
                if i == index {
                    selected_style
                } else {
                    Style::default()
                },
            ));
            ListItem::new(lines)
        }))
    } else {
        List::new(rows.iter().map(Row::line))
            .highlight_symbol("> ")
            .highlight_style(selected_style)
    };
    frame.render_stateful_widget(list.block(panel(list_title, accent)), list_area, state);
    if let Some(area) = detail_area {
        let detail = if tree || matches!(layout, MenuLayout::History | MenuLayout::Review) {
            let mut lines = vec![Line::styled(
                display(&row.label),
                Style::new().add_modifier(Modifier::BOLD),
            )];
            if !row.detail.is_empty() {
                if area.height >= 8 {
                    lines.push(Line::default());
                }
                lines.extend(row.detail.lines().map(|line| Line::raw(display(line))));
            }
            Text::from(lines)
        } else if row.detail.is_empty() {
            Text::from(display(&row.label))
        } else {
            Text::from(format!("{}\n{}", display(&row.label), display(detail)))
        };
        frame.render_widget(
            Paragraph::new(detail)
                .wrap(Wrap { trim: true })
                .block(panel(detail_title, accent).padding(Padding::horizontal(1))),
            area,
        );
    }

    let mut budget = usize::from(list_area.height.saturating_sub(2));
    if !tree {
        return budget.max(1);
    }
    rows.iter()
        .skip(state.offset())
        .take_while(|row| {
            let height = 1 + usize::from(row.section.is_some());
            if height > budget {
                return false;
            }
            budget -= height;
            true
        })
        .count()
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn routing_banner_reserves_room_for_content_and_stays_readable_without_color() -> Result<()> {
        let finding = "Git HTTPS: Another helper can run before the enrolled one.";
        for (height, color, full) in [(24, true, true), (12, false, false)] {
            let mut screen = Terminal::new(TestBackend::new(44, height))?;
            let chrome = Chrome::new(color, &[finding.to_owned()]);
            screen.draw(|frame| {
                let body = chrome.render(frame, "Check / Repository", "Enter/Esc Back");
                assert!(body.height >= 6);
                frame.render_widget(Paragraph::new("Checkout report"), body);
            })?;
            let buffer = screen.backend().buffer();
            let rows: Vec<_> = buffer
                .content()
                .chunks(44)
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                .collect();
            let heading_row = rows.iter().position(|row| row.contains(HEADING)).unwrap();
            let report_row = rows
                .iter()
                .position(|row| row.contains("Checkout report"))
                .unwrap();
            let heading_column = rows[heading_row].chars().position(|ch| ch == '[').unwrap();
            let cell = &buffer[(heading_column as u16, heading_row as u16)];
            assert!(rows[heading_row].contains("F2 Details"));
            assert_eq!(cell.modifier.contains(Modifier::SLOW_BLINK), color);
            assert_eq!(cell.fg, if color { Color::LightRed } else { Color::Reset });
            assert!(heading_row < report_row);
            assert!(rows[usize::from(height - 1)].contains("Enter/Esc Back"));
            assert_eq!(rows.iter().any(|row| row.contains("Git HTTPS:")), full);
            if full {
                assert!(rows[report_row - 1].trim().is_empty());
                assert!(
                    !buffer[(2, (heading_row + 1) as u16)]
                        .modifier
                        .contains(Modifier::SLOW_BLINK)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn setup_tree_shows_the_next_step_and_groups_choices_without_extra_selection_rows() -> Result<()>
    {
        let mut screen = Terminal::new(TestBackend::new(100, 24))?;
        let mut rows = [
            Row::new("Profile: work", "Work profile"),
            Row::new(
                "Add or register a directory",
                "Pick an existing project folder.",
            ),
            Row::new(
                "Git profile priority",
                "Pick which settings Git uses first.",
            ),
            Row::new("Review changes", "Read the proposed changes."),
        ];
        rows[0].section = Some("Profiles and folders");
        rows[0].expanded = Some(true);
        rows[1].parent = Some(0);
        rows[2].section = Some("Git and GitHub settings");
        rows[3].section = Some("Review and finish");
        let mut state = ListState::default().with_selected(Some(1));
        screen.draw(|frame| {
            render_menu(
                frame,
                &Chrome::new(true, &[]),
                "Setup / Configure profiles",
                "Next: Add a folder to work.\nDraft only | Profiles: 1 | Folders: 0",
                &rows,
                &mut state,
                MenuLayout::SetupTree,
            );
        })?;
        let buffer = screen.backend().buffer();
        let text = buffer
            .content()
            .chunks(100)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Next: Add a folder to work."));
        assert!(text.contains("Draft only | Profiles: 1 | Folders: 0"));
        let profiles = text.find("Profiles and folders").expect(&text);
        let selected = text
            .find(">       Add or register a directory")
            .expect(&text);
        let settings = text.find("Git and GitHub settings").expect(&text);
        let finish = text.find("Review and finish").expect(&text);
        assert!(profiles < selected && selected < settings && settings < finish);
        assert!(text.contains("Setup options  2/4"));
        assert!(text.contains("Pick an existing project folder."));
        Ok(())
    }

    #[test]
    fn narrow_monochrome_tree_scrolls_to_the_selection_and_keeps_navigation_visible() -> Result<()>
    {
        let mut screen = Terminal::new(TestBackend::new(44, 13))?;
        let mut rows: Vec<_> = (0..20)
            .map(|i| Row::new(format!("Profile {i}"), "Draft"))
            .collect();
        rows.push(Row::new("Review changes", "Read the proposed changes."));
        rows[0].section = Some("Profiles and folders");
        rows[20].section = Some("Review and finish");
        let mut state = ListState::default().with_selected(Some(20));
        screen.draw(|frame| {
            render_menu(
                frame,
                &Chrome::default(),
                "Setup / Profiles",
                "Nothing has been written.",
                &rows,
                &mut state,
                MenuLayout::SetupTree,
            );
        })?;
        let text = screen
            .backend()
            .buffer()
            .content()
            .chunks(44)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(">   Review changes"));
        assert!(text.contains("Review and finish"));
        assert!(text.contains("Esc Back"));
        assert!(text.contains("21/21"));
        Ok(())
    }
}
