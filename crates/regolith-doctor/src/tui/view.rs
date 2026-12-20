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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use doctor_core::fix::{Transaction, TxState};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use super::super::app::Question;
    use super::super::fixtures;
    use super::super::keys::Key;
    use super::*;

    const UTF8: Look = Look {
        charset: Charset { utf8: true },
        color: true,
    };
    const PLAIN: Look = Look {
        charset: Charset { utf8: false },
        color: false,
    };

    /// Draws `app` on a terminal of `width` x `height`; the buffer drawn.
    fn draw_on(app: &mut App, look: Look, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app, look)).unwrap();
        terminal.backend().buffer().clone()
    }

    /// The text of each line of a buffer, without trailing blanks.
    fn lines(buffer: &Buffer) -> Vec<String> {
        let area = buffer.area;
        (0..area.height)
            .map(|y| {
                let line: String = (0..area.width)
                    .map(|x| buffer[(x, y)].symbol().to_owned())
                    .collect();
                line.trim_end().to_owned()
            })
            .collect()
    }

    fn screen(app: &mut App, look: Look) -> Vec<String> {
        lines(&draw_on(app, look, 100, 30))
    }

    #[test]
    fn a_terminal_below_80x24_gets_one_line_saying_so() {
        let mut app = App::new(None);
        let shown = lines(&draw_on(&mut app, UTF8, 79, 24));
        assert_eq!(shown[0], "Too small: 79x24; 80x24 required");
        assert!(shown[1..].iter().all(String::is_empty));
        let shown = lines(&draw_on(&mut app, UTF8, 80, 23));
        assert_eq!(shown[0], "Too small: 80x23; 80x24 required");
    }

    #[test]
    fn while_scanning_the_header_says_so_and_the_panes_are_empty() {
        let mut app = App::new(None);
        let shown = screen(&mut app, UTF8);
        assert_eq!(shown[0], "Regolith Doctor | Scanning...");
        assert!(shown[1].starts_with("┌Findings"), "{}", shown[1]);
        assert!(shown[1].contains("┐┌Detail"), "{}", shown[1]);
        assert_eq!(
            shown[29],
            "q quit  ? keys  1 2 3 screens  j/k move  Enter fold  g group  i info  s session  r rescan  PgUp/PgDn"
        );
    }

    #[test]
    fn the_findings_screen_shows_the_list_and_the_selected_detail() {
        let tree = fixtures::tree();
        let mut app = fixtures::app(&tree);
        app.key(Key::Down);
        let (errors, warnings, info) = app.counts();
        let shown = screen(&mut app, UTF8);
        assert_eq!(
            shown[0],
            format!(
                "Regolith Doctor | Findings | session: both | grouped by area | {errors} errors, {warnings} warnings, {info} info"
            )
        );
        let selected = model::row_label(&app.shown, app.finding_row().unwrap());
        let row = shown.iter().find(|line| line.contains("│> ")).unwrap();
        assert!(
            row.starts_with(&format!("│> {}", &selected[..20])),
            "{row} / {selected}"
        );
        let heading = app.detail().lines().next().unwrap().to_owned();
        assert!(
            shown[2].contains(&format!("│{}", &heading[..20])),
            "{}",
            shown[2]
        );
        // An info row is cyan.
        app.shown.findings.push(doctor_core::Finding::new(
            doctor_core::CheckId::new(doctor_core::Area::Bar, 1),
            Severity::Info,
            "a note",
        ));
        app.rows = model::finding_rows(&app.shown, app.grouping, &BTreeSet::new());
        let buffer = draw_on(&mut app, UTF8, 100, 30);
        let y = (2..29)
            .find(|&y| lines(&buffer)[usize::from(y)].contains("BAR-001 info: a note"))
            .unwrap();
        assert_eq!(buffer[(3, y)].fg, Color::Cyan);
        // An error row is red when colour is allowed, plain otherwise.
        let buffer = draw_on(&mut app, UTF8, 100, 30);
        let y = (2..29)
            .find(|&y| lines(&buffer)[usize::from(y)].contains(" error: "))
            .unwrap();
        assert_eq!(buffer[(3, y)].fg, Color::Red);
        let buffer = draw_on(&mut app, PLAIN, 100, 30);
        assert_eq!(buffer[(3, y)].fg, Color::Reset);
    }

    #[test]
    fn without_utf8_the_frames_are_ascii() {
        let tree = fixtures::tree();
        let mut app = fixtures::app(&tree);
        let shown = screen(&mut app, PLAIN);
        assert!(shown[1].starts_with("+Findings---"), "{}", shown[1]);
        assert!(shown[28].starts_with("+---"), "{}", shown[28]);
        assert!(shown[2].starts_with("|> - "), "{}", shown[2]);
        assert!(shown.iter().all(|line| line.is_ascii()));
    }

    #[test]
    fn the_fixes_screen_shows_rows_patches_and_results() {
        let tree = fixtures::tree();
        let mut app = fixtures::app(&tree);
        app.key(Key::Char('2'));
        app.chosen = BTreeSet::from([1]);
        let shown = screen(&mut app, UTF8);
        assert!(shown[0].contains("| Fixes |"), "{}", shown[0]);
        assert!(shown[1].starts_with("┌Plan"), "{}", shown[1]);
        assert!(shown[1].contains("┌Patch"), "{}", shown[1]);
        assert!(
            shown[2].starts_with("│> edit /etc/apt/sources.list.d/extra.list"),
            "{}",
            shown[2]
        );
        assert!(shown[3].starts_with("│    [x] APT-010 "), "{}", shown[3]);
        assert!(
            shown[2].contains("│--- a/etc/apt/sources.list.d/extra.list"),
            "{}",
            shown[2]
        );
        assert!(
            shown[5].contains("│-deb [trusted=yes signed-by="),
            "{}",
            shown[5]
        );
        assert!(shown[6].contains("│+deb [signed-by="), "{}", shown[6]);
        assert_eq!(
            shown[29],
            "q quit  ? keys  1 2 3 screens  j/k move  Space choose  a apply  s session  r rescan  PgUp/PgDn patch"
        );
        // Patch lines are coloured by kind.
        let buffer = draw_on(&mut app, UTF8, 100, 30);
        let x = 46;
        assert!(buffer[(x, 2)].modifier.contains(Modifier::BOLD));
        assert_eq!(buffer[(x, 4)].fg, Color::Cyan);
        assert_eq!(buffer[(x, 5)].fg, Color::Red);
        assert_eq!(buffer[(x, 6)].fg, Color::Green);
        // A result replaces the patch until the selection moves.
        app.set_result(
            Screen::Fixes,
            vec!["changed /etc/apt/sources.list.d/extra.list (APT-010)".into()],
        );
        app.question = Some(Question::Apply);
        let shown = screen(&mut app, UTF8);
        assert!(shown[1].contains("┌Result"), "{}", shown[1]);
        assert!(
            shown[2].contains("│changed /etc/apt/sources.list.d/extra.list (APT-010)"),
            "{}",
            shown[2]
        );
        assert_eq!(shown[29], "Apply the chosen fixes? [y/N]");
        app.question = None;
        app.status = Some("Applied nothing".into());
        assert_eq!(screen(&mut app, UTF8)[29], "Applied nothing");
    }

    #[test]
    fn a_plan_that_failed_or_a_fix_without_patch_shows_why() {
        let tree = fixtures::tree();
        let mut app = fixtures::app(&tree);
        app.key(Key::Char('2'));
        app.key(Key::Down);
        let view = app.plan.as_mut().unwrap().as_mut().unwrap();
        view.item_patches.insert(1, Err("the file changed".into()));
        let shown = screen(&mut app, UTF8);
        assert!(shown[2].contains("│the file changed"), "{}", shown[2]);
        // Context lines are plain; a last line without newline is shown.
        let view = app.plan.as_mut().unwrap().as_mut().unwrap();
        view.item_patches.insert(1, Ok(b" kept\n+added".to_vec()));
        let buffer = draw_on(&mut app, UTF8, 100, 30);
        let shown = lines(&buffer);
        assert!(shown[2].contains("│ kept"), "{}", shown[2]);
        assert!(shown[3].contains("│+added"), "{}", shown[3]);
        assert_eq!(buffer[(46, 2)].fg, Color::Reset);
        app.selected[1] = 99;
        let shown = screen(&mut app, PLAIN);
        // No row of that number: the right pane is empty.
        assert!(
            shown[2].ends_with(&format!("||{}|", " ".repeat(53))),
            "{}",
            shown[2]
        );
        app.plan = Some(Err("cannot read /etc/apt".into()));
        app.plan_rows.clear();
        let shown = screen(&mut app, UTF8);
        assert!(
            shown[2].contains("│The plan could not be made: cannot read /etc/apt"),
            "{}",
            shown[2]
        );
        app.plan = None;
        let shown = screen(&mut app, UTF8);
        assert_eq!(
            shown[2],
            format!("│{}││{}│", " ".repeat(43), " ".repeat(53))
        );
    }

    #[test]
    fn the_history_screen_lists_transactions_and_their_files() {
        let tree = fixtures::tree();
        let mut app = fixtures::app(&tree);
        app.key(Key::Char('3'));
        app.history = Ok(vec![Transaction {
            txid: "20261207T000000.000000000Z".into(),
            state: TxState::Applied,
            ids: vec![doctor_core::CheckId::new(doctor_core::Area::Apt, 1)],
            paths: vec!["/etc/apt/sources.list.d/regolith.list".into()],
        }]);
        let shown = screen(&mut app, UTF8);
        assert!(
            shown[1].starts_with("┌Transactions") && shown[1].contains("┌Files"),
            "{}",
            shown[1]
        );
        assert!(
            shown[2].starts_with("│> 20261207T000000.000000000Z applied APT-00│"),
            "{}",
            shown[2]
        );
        assert!(
            shown[2].contains("│/etc/apt/sources.list.d/regolith.list"),
            "{}",
            shown[2]
        );
        assert_eq!(
            shown[29],
            "q quit  ? keys  1 2 3 screens  j/k move  u undo  s session  r rescan  PgUp/PgDn files"
        );
        app.set_result(Screen::History, vec!["undone".into()]);
        assert!(screen(&mut app, UTF8)[1].contains("┌Result"));
        app.result[2] = None;
        app.selected[2] = 5;
        app.history = Err("cannot read the store".into());
        let shown = screen(&mut app, UTF8);
        assert!(
            shown[2].starts_with(&format!("│{}│", " ".repeat(43))),
            "{}",
            shown[2]
        );
        assert!(
            shown[2].contains("│The transactions could not be read: cannot read the  │"),
            "{}",
            shown[2]
        );
        assert!(shown[3].contains("│store"), "{}", shown[3]);
        app.history = Ok(Vec::new());
        assert_eq!(
            screen(&mut app, UTF8)[2],
            format!("│{}││{}│", " ".repeat(43), " ".repeat(53))
        );
    }

    #[test]
    fn the_list_scrolls_to_keep_the_selected_row_in_view() {
        let tree = fixtures::tree();
        let mut app = fixtures::app(&tree);
        // 30 skipped checks: more rows than the 20 lines inside the frames
        // of a 24-line terminal.
        app.shown.skipped = (1..=30)
            .map(|n| doctor_core::report::Skipped {
                id: doctor_core::CheckId::new(doctor_core::Area::Cfg, n),
                reason: "needs-session".into(),
            })
            .collect();
        app.rows = model::finding_rows(&app.shown, app.grouping, &BTreeSet::new());
        let rows = app.rows.len();
        app.key(Key::End);
        let shown = lines(&draw_on(&mut app, UTF8, 80, 24));
        assert_eq!(*app.offset_mut(Screen::Findings), rows - 20);
        assert!(
            shown[21].starts_with("│> CFG-030 needs-session"),
            "{}",
            shown[21]
        );
        app.key(Key::Home);
        let shown = lines(&draw_on(&mut app, UTF8, 80, 24));
        assert_eq!(*app.offset_mut(Screen::Findings), 0);
        assert!(shown[2].starts_with("│> - "), "{}", shown[2]);
        // The right pane cannot be scrolled past its last page.
        app.key(Key::Down);
        app.set_scroll(Screen::Findings, 10_000);
        draw_on(&mut app, UTF8, 80, 24);
        let detail = Charset { utf8: true }.wrap(&app.detail(), 42).len();
        assert!(detail > 20, "{detail}");
        assert_eq!(app.scroll(Screen::Findings), detail - 20);
        assert_eq!(app.page, 20);
    }

    #[test]
    fn the_key_table_is_drawn_over_the_panes() {
        let tree = fixtures::tree();
        let mut app = fixtures::app(&tree);
        app.overlay = true;
        let shown = screen(&mut app, UTF8);
        let top = shown
            .iter()
            .position(|line| line.contains("┌Keys"))
            .unwrap();
        assert!(
            shown[top + 1].contains("│Up/Down, k/j  move the selection"),
            "{}",
            shown[top + 1]
        );
        assert!(
            shown[top + KEYS.len()].contains("│q             quit"),
            "{}",
            shown[top + KEYS.len()]
        );
        let plain = screen(&mut app, PLAIN);
        assert!(plain[top].contains("+Keys"), "{}", plain[top]);
    }
}
