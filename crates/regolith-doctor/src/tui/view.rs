//! Drawing a frame: the header line, two framed panes, the last line, and
//! the key table over the panes.

use doctor_core::Severity;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, Paragraph};

use super::app::{App, Screen};
use super::model::{self, Row};
use super::text::Charset;

/// The smallest terminal the screens fit.
pub const MIN_WIDTH: u16 = 80;
pub const MIN_HEIGHT: u16 = 24;

/// How frames are drawn on this terminal.
#[derive(Debug, Clone, Copy)]
pub struct Look {
    pub charset: Charset,
    /// Whether colours may be used; styling such as reverse video is used
    /// either way.
    pub color: bool,
}

impl Look {
    fn border(self) -> border::Set {
        if self.charset.utf8 {
            border::PLAIN
        } else {
            border::Set {
                top_left: "+",
                top_right: "+",
                bottom_left: "+",
                bottom_right: "+",
                vertical_left: "|",
                vertical_right: "|",
                horizontal_top: "-",
                horizontal_bottom: "-",
            }
        }
    }

    fn fg(self, color: Color) -> Style {
        if self.color {
            Style::new().fg(color)
        } else {
            Style::new()
        }
    }
}

const KEYS: &[(&str, &str)] = &[
    ("Up/Down, k/j", "move the selection"),
    ("Home/End", "first or last row"),
    ("PgUp/PgDn", "page the right-hand pane"),
    ("1 2 3", "Findings, Fixes, History"),
    ("r", "run the checks again"),
    ("s", "session filter: both, i3, sway"),
    ("g", "group by area or by severity (Findings)"),
    ("i", "hide or show info findings (Findings)"),
    ("Enter, Space", "fold or unfold a group (Findings)"),
    ("Space", "choose a guided fix or take it back (Fixes)"),
    ("a", "apply the chosen fixes (Fixes)"),
    ("u", "undo the selected transaction (History)"),
    ("?", "this table; any key closes it"),
    ("Esc", "close this table or cancel a question"),
    ("q", "quit"),
];

fn hints(screen: Screen) -> &'static str {
    match screen {
        Screen::Findings => {
            "q quit  ? keys  1 2 3 screens  j/k move  Enter fold  g group  i info  s session  r rescan  PgUp/PgDn detail"
        }
        Screen::Fixes => {
            "q quit  ? keys  1 2 3 screens  j/k move  Space choose  a apply  s session  r rescan  PgUp/PgDn patch"
        }
        Screen::History => {
            "q quit  ? keys  1 2 3 screens  j/k move  u undo  s session  r rescan  PgUp/PgDn files"
        }
    }
}

/// Draws the whole frame.
pub fn draw(frame: &mut Frame<'_>, app: &mut App, look: Look) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let message = format!(
            "Too small: {}x{}; {MIN_WIDTH}x{MIN_HEIGHT} required",
            area.width, area.height
        );
        frame.render_widget(Paragraph::new(message), Rect { height: 1, ..area });
        return;
    }
    let header = Rect { height: 1, ..area };
    let footer = Rect {
        y: area.bottom() - 1,
        height: 1,
        ..area
    };
    let body = Rect {
        y: area.y + 1,
        height: area.height - 2,
        ..area
    };
    let left_width = body.width * 9 / 20;
    let left = Rect {
        width: left_width,
        ..body
    };
    let right = Rect {
        x: body.x + left_width,
        width: body.width - left_width,
        ..body
    };

    let bold = Style::new().add_modifier(Modifier::BOLD);
    frame.render_widget(
        Paragraph::new(look.charset.clean(&header_text(app))).style(bold),
        header,
    );
    frame.render_widget(
        Paragraph::new(look.charset.clean(&footer_text(app))),
        footer,
    );

    let (left_title, right_title) = titles(app);
    draw_list(frame, app, look, left, left_title);
    draw_right(frame, app, look, right, right_title);
    if app.overlay {
        draw_keys(frame, look, body);
    }
}

/// Line 1: the program, the screen, the filter, the grouping and the
/// counts of the findings shown; only the scan while one runs.
fn header_text(app: &App) -> String {
    if app.scanning {
        return "Regolith Doctor | Scanning...".to_owned();
    }
    let (errors, warnings, info) = app.counts();
    format!(
        "Regolith Doctor | {} | session: {} | grouped by {} | {errors} errors, {warnings} warnings, {info} info",
        app.screen.name(),
        model::session_word(app.session),
        app.grouping.word(),
    )
}

/// The last line: a question, else what the last action did, else the
/// screen's keys.
fn footer_text(app: &App) -> String {
    if let Some(question) = &app.question {
        question.text()
    } else if let Some(status) = &app.status {
        status.clone()
    } else {
        hints(app.screen).to_owned()
    }
}

fn titles(app: &App) -> (&'static str, &'static str) {
    match app.screen {
        Screen::Findings => ("Findings", "Detail"),
        Screen::Fixes => (
            "Plan",
            if app.result(Screen::Fixes).is_some() {
                "Result"
            } else {
                "Patch"
            },
        ),
        Screen::History => (
            "Transactions",
            if app.result(Screen::History).is_some() {
                "Result"
            } else {
                "Files"
            },
        ),
    }
}

fn block(look: Look, title: &'static str) -> Block<'static> {
    Block::bordered()
        .border_set(look.border())
        .title(Line::from(title))
}

/// The rows of the current screen's left pane, each with its style.
fn list_rows(app: &App, look: Look) -> Vec<(String, Style)> {
    match app.screen {
        Screen::Findings => app
            .rows
            .iter()
            .map(|row| {
                let style = match row {
                    Row::Group { .. } => Style::new().add_modifier(Modifier::BOLD),
                    Row::Finding(i) => match app.shown.findings[*i].severity {
                        Severity::Error => look.fg(Color::Red),
                        Severity::Warning => look.fg(Color::Yellow),
                        Severity::Info => look.fg(Color::Cyan),
                    },
                    Row::Skipped(_) | Row::Failure(_) => Style::new(),
                };
                (model::row_label(&app.shown, row), style)
            })
            .collect(),
        Screen::Fixes => match &app.plan {
            Some(Ok(view)) => app
                .plan_rows
                .iter()
                .map(|row| (view.label(row, &app.chosen), Style::new()))
                .collect(),
            _ => Vec::new(),
        },
        Screen::History => match &app.history {
            Ok(transactions) => transactions
                .iter()
                .map(|tx| (model::transaction_label(tx), Style::new()))
                .collect(),
            Err(_) => Vec::new(),
        },
    }
}

/// The left pane: the selected row starts with `> `, every other row
/// with two blanks; rows are cut at the frame.
fn draw_list(frame: &mut Frame<'_>, app: &mut App, look: Look, area: Rect, title: &'static str) {
    let screen = app.screen;
    let rows = list_rows(app, look);
    let height = usize::from(area.height.saturating_sub(2));
    let selected = app.selected(screen).min(rows.len().saturating_sub(1));
    let offset = app.offset_mut(screen);
    if selected < *offset {
        *offset = selected;
    } else if height > 0 && selected >= *offset + height {
        *offset = selected + 1 - height;
    }
    let first = (*offset).min(rows.len());
    let lines: Vec<Line<'_>> = rows[first..]
        .iter()
        .take(height)
        .enumerate()
        .map(|(n, (label, style))| {
            let is_selected = first + n == selected;
            let marker = if is_selected { "> " } else { "  " };
            let text = format!("{marker}{}", look.charset.clean(label));
            let style = if is_selected {
                style.add_modifier(Modifier::REVERSED)
            } else {
                *style
            };
            Line::styled(text, style)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines).block(block(look, title)), area);
}

/// The right pane's lines for the inner width, each with its style.
fn right_lines(app: &App, look: Look, width: usize) -> Vec<(String, Style)> {
    let prose = |text: &str| -> Vec<(String, Style)> {
        look.charset
            .wrap(text, width)
            .into_iter()
            .map(|line| (line, Style::new()))
            .collect()
    };
    if let Some(lines) = app.result(app.screen) {
        return prose(&lines.join("\n"));
    }
    match app.screen {
        Screen::Findings => prose(&app.detail()),
        Screen::Fixes => {
            let Some(Ok(view)) = &app.plan else {
                return match &app.plan {
                    Some(Err(e)) => prose(&format!("The plan could not be made: {e}")),
                    _ => Vec::new(),
                };
            };
            let Some(row) = app.plan_rows.get(app.selected(Screen::Fixes)) else {
                return Vec::new();
            };
            match view.patch(row) {
                Ok(patch) => patch_lines(&patch, look),
                Err(e) => prose(&e),
            }
        }
        Screen::History => match &app.history {
            Ok(transactions) => transactions
                .get(app.selected(Screen::History))
                .map(|tx| {
                    tx.paths
                        .iter()
                        .map(|path| (look.charset.clean(path), Style::new()))
                        .collect()
                })
                .unwrap_or_default(),
            Err(e) => prose(&format!("The transactions could not be read: {e}")),
        },
    }
}

/// A patch, one line per row: never wrapped, tabs expanded.
fn patch_lines(patch: &[u8], look: Look) -> Vec<(String, Style)> {
    let text = String::from_utf8_lossy(patch);
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    lines
        .into_iter()
        .map(|line| {
            let style = if line.starts_with("+++") || line.starts_with("---") {
                Style::new().add_modifier(Modifier::BOLD)
            } else if line.starts_with('+') {
                look.fg(Color::Green)
            } else if line.starts_with('-') {
                look.fg(Color::Red)
            } else if line.starts_with("@@") {
                look.fg(Color::Cyan)
            } else {
                Style::new()
            };
            (look.charset.patch_line(line), style)
        })
        .collect()
}

fn draw_right(frame: &mut Frame<'_>, app: &mut App, look: Look, area: Rect, title: &'static str) {
    let width = usize::from(area.width.saturating_sub(2));
    let height = usize::from(area.height.saturating_sub(2));
    let lines = right_lines(app, look, width);
    app.page = height.max(1);
    let screen = app.screen;
    let scroll = app.scroll(screen).min(lines.len().saturating_sub(height));
    app.set_scroll(screen, scroll);
    let shown: Vec<Line<'_>> = lines
        .into_iter()
        .skip(scroll)
        .take(height)
        .map(|(text, style)| Line::styled(text, style))
        .collect();
    frame.render_widget(Paragraph::new(shown).block(block(look, title)), area);
}

/// The key table, over the panes.
fn draw_keys(frame: &mut Frame<'_>, look: Look, body: Rect) {
    let key_width = KEYS.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    let lines: Vec<Line<'_>> = KEYS
        .iter()
        .map(|(key, what)| Line::from(format!("{key:<key_width$}  {what}")))
        .collect();
    let width = KEYS
        .iter()
        .map(|(_, what)| key_width + 2 + what.len())
        .max()
        .unwrap_or(0) as u16
        + 4;
    let width = width.min(body.width);
    let height = (KEYS.len() as u16 + 2).min(body.height);
    let area = Rect {
        x: body.x + (body.width - width) / 2,
        y: body.y + (body.height - height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_set(look.border())
        .title(Line::from("Keys"));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}
