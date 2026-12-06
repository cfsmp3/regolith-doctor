//! The front end's state and what each key does to it.

use std::collections::BTreeSet;

use doctor_core::fix::Transaction;
use doctor_core::{Registry, Report, Session, Severity};

use super::keys::Key;
use super::model::{
    self, Grouping, PlanRow, PlanView, Row, RowKey, Shown, finding_rows, next_session, row_key,
};

/// The three screens, in the order of their keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Findings,
    Fixes,
    History,
}

impl Screen {
    pub fn name(self) -> &'static str {
        match self {
            Screen::Findings => "Findings",
            Screen::Fixes => "Fixes",
            Screen::History => "History",
        }
    }

    fn index(self) -> usize {
        match self {
            Screen::Findings => 0,
            Screen::Fixes => 1,
            Screen::History => 2,
        }
    }
}

/// What one run of the checks found.
pub struct Scan {
    pub report: Result<Report, String>,
    pub plan: Result<PlanView, String>,
    pub history: Result<Vec<Transaction>, String>,
}

/// A question on the last line, waiting for `y`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Question {
    Apply,
    Undo(String),
}

impl Question {
    pub fn text(&self) -> String {
        match self {
            Question::Apply => "Apply the chosen fixes? [y/N]".to_owned(),
            Question::Undo(txid) => format!("Undo {txid}? [y/N]"),
        }
    }
}

/// What the caller must do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Nothing,
    Quit(u8),
    Rescan,
    Apply,
    Undo(String),
}

/// Everything the screens show.
pub struct App {
    registry: Registry,
    pub screen: Screen,
    pub session: Option<Session>,
    pub grouping: Grouping,
    pub hide_info: bool,
    folded: BTreeSet<String>,
    /// A scan is running; its result replaces what is shown.
    pub scanning: bool,
    report: Option<Report>,
    pub shown: Shown,
    pub rows: Vec<Row>,
    pub plan: Option<Result<PlanView, String>>,
    pub plan_rows: Vec<PlanRow>,
    /// The guided items chosen, by plan item.
    pub chosen: BTreeSet<usize>,
    pub history: Result<Vec<Transaction>, String>,
    /// The selected row of each screen's left pane.
    pub selected: [usize; 3],
    /// The first line shown in each screen's right pane.
    pub scroll: [usize; 3],
    /// The first row shown in each screen's left pane.
    pub offset: [usize; 3],
    /// Lines in a page of the right pane, as last drawn.
    pub page: usize,
    pub overlay: bool,
    pub question: Option<Question>,
    pub status: Option<String>,
    /// The outcome of the last apply (Fixes) or undo (History).
    pub result: [Option<Vec<String>>; 3],
}

impl App {
    pub fn new(session: Option<Session>) -> App {
        App {
            registry: doctor_checks::registry(),
            screen: Screen::Findings,
            session,
            grouping: Grouping::Area,
            hide_info: false,
            folded: BTreeSet::new(),
            scanning: true,
            report: None,
            shown: Shown::default(),
            rows: Vec::new(),
            plan: None,
            plan_rows: Vec::new(),
            chosen: BTreeSet::new(),
            history: Ok(Vec::new()),
            selected: [0; 3],
            scroll: [0; 3],
            offset: [0; 3],
            page: 1,
            overlay: false,
            question: None,
            status: None,
            result: [None, None, None],
        }
    }

    /// The number of rows in the current screen's left pane.
    pub fn row_count(&self, screen: Screen) -> usize {
        match screen {
            Screen::Findings => self.rows.len(),
            Screen::Fixes => self.plan_rows.len(),
            Screen::History => self.history.as_ref().map_or(0, Vec::len),
        }
    }

    pub fn selected(&self, screen: Screen) -> usize {
        self.selected[screen.index()]
    }

    pub fn scroll(&self, screen: Screen) -> usize {
        self.scroll[screen.index()]
    }

    pub fn set_scroll(&mut self, screen: Screen, scroll: usize) {
        self.scroll[screen.index()] = scroll;
    }

    pub fn offset_mut(&mut self, screen: Screen) -> &mut usize {
        &mut self.offset[screen.index()]
    }

    pub fn result(&self, screen: Screen) -> Option<&[String]> {
        self.result[screen.index()].as_deref()
    }

    pub fn set_result(&mut self, screen: Screen, lines: Vec<String>) {
        self.result[screen.index()] = Some(lines);
        self.scroll[screen.index()] = 0;
    }

    /// The header's counts: the findings shown, by severity.
    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.shown.count(Severity::Error),
            self.shown.count(Severity::Warning),
            self.shown.count(Severity::Info),
        )
    }

    /// What a key does. Ctrl-C always ends the program; while the key
    /// table is shown, any key only closes it; while a question waits,
    /// only `y` or `Y` accepts and any other key declines.
    pub fn key(&mut self, key: Key) -> Command {
        if key == Key::Interrupt {
            return Command::Quit(130);
        }
        if self.overlay {
            self.overlay = false;
            return Command::Nothing;
        }
        if self.scanning {
            // Keys pressed during a scan are dropped; no question can be
            // waiting then.
            return if key == Key::Char('q') {
                Command::Quit(0)
            } else {
                Command::Nothing
            };
        }
        self.status = None;
        if let Some(question) = self.question.take() {
            if matches!(key, Key::Char('y' | 'Y')) {
                return match question {
                    Question::Apply => Command::Apply,
                    Question::Undo(txid) => Command::Undo(txid),
                };
            }
            self.status = Some("Cancelled; nothing was changed".to_owned());
            return Command::Nothing;
        }
        if key == Key::Char('q') {
            return Command::Quit(0);
        }
        match key {
            Key::Char('?') => self.overlay = true,
            Key::Char('1') => self.screen = Screen::Findings,
            Key::Char('2') => self.screen = Screen::Fixes,
            Key::Char('3') => self.screen = Screen::History,
            Key::Up | Key::Char('k') => self.select(|at, _| at.saturating_sub(1)),
            Key::Down | Key::Char('j') => self.select(|at, count| (at + 1).min(count - 1)),
            Key::Home => self.select(|_, _| 0),
            Key::End => self.select(|_, count| count - 1),
            Key::PageDown => {
                let scroll = self.scroll(self.screen) + self.page;
                self.set_scroll(self.screen, scroll);
            }
            Key::PageUp => {
                let scroll = self.scroll(self.screen).saturating_sub(self.page);
                self.set_scroll(self.screen, scroll);
            }
            Key::Char('r') => {
                self.scanning = true;
                return Command::Rescan;
            }
            Key::Char('s') => {
                self.session = next_session(self.session);
                self.refilter();
            }
            _ => return self.screen_key(key),
        }
        Command::Nothing
    }

    /// The keys of one screen.
    fn screen_key(&mut self, key: Key) -> Command {
        match (self.screen, key) {
            (Screen::Findings, Key::Char('g')) => {
                self.grouping = self.grouping.toggled();
                self.refilter();
            }
            (Screen::Findings, Key::Char('i')) => {
                self.hide_info = !self.hide_info;
                self.refilter();
            }
            (Screen::Findings, Key::Enter | Key::Char(' ')) => {
                if let Some(Row::Group { name, .. }) =
                    self.rows.get(self.selected(Screen::Findings))
                {
                    let name = name.clone();
                    if !self.folded.remove(&name) {
                        self.folded.insert(name);
                    }
                    self.refilter();
                }
            }
            (Screen::Fixes, Key::Char(' ')) => self.toggle_choice(),
            (Screen::Fixes, Key::Char('a')) => match &self.plan {
                Some(Ok(_)) => self.question = Some(Question::Apply),
                Some(Err(e)) => self.status = Some(format!("No plan to apply: {e}")),
                None => {}
            },
            (Screen::History, Key::Char('u')) => {
                let at = self.selected(Screen::History);
                match self.history.as_ref().ok().and_then(|txs| txs.get(at)) {
                    Some(tx) => self.question = Some(Question::Undo(tx.txid.clone())),
                    None => self.status = Some("No transaction to undo".to_owned()),
                }
            }
            _ => {}
        }
        Command::Nothing
    }

    /// Moves the selection of the current screen. When it lands on another
    /// row, the right pane goes back to that row's content, from its top;
    /// a `Result` stays until then.
    fn select(&mut self, to: impl Fn(usize, usize) -> usize) {
        let count = self.row_count(self.screen);
        if count == 0 {
            return;
        }
        let index = self.screen.index();
        let next = to(self.selected[index].min(count - 1), count);
        if next != self.selected[index] {
            self.scroll[index] = 0;
            self.result[index] = None;
        }
        self.selected[index] = next;
    }

    fn toggle_choice(&mut self) {
        let Some(Ok(view)) = &self.plan else {
            return;
        };
        let Some(row) = self.plan_rows.get(self.selected(Screen::Fixes)) else {
            return;
        };
        let Some(item) = view.guided(row) else {
            return;
        };
        let id = view.plan.items()[item].finding.id;
        if self.chosen.remove(&item) {
            self.status = Some(format!("{id} taken back"));
        } else {
            self.chosen.insert(item);
            self.status = Some(format!("{id} chosen"));
        }
    }

    /// Rebuilds the Findings list after the filter, the grouping, the info
    /// switch, a fold or the report changed, keeping the selected row when
    /// it is still there and selecting the first row otherwise.
    fn refilter(&mut self) {
        let at = self.selected(Screen::Findings);
        let kept: Option<RowKey> = self.rows.get(at).map(|row| row_key(&self.shown, row));
        self.shown = match &self.report {
            Some(report) => Shown::new(report, &self.registry, self.session, self.hide_info),
            None => Shown::default(),
        };
        self.rows = finding_rows(&self.shown, self.grouping, &self.folded);
        let found = kept.and_then(|key| {
            self.rows
                .iter()
                .position(|row| row_key(&self.shown, row) == key)
        });
        if found != Some(at) {
            self.scroll[Screen::Findings.index()] = 0;
        }
        self.selected[Screen::Findings.index()] = found.unwrap_or(0);
    }

    /// Takes a finished scan in: the findings, the plan with the choices
    /// that still apply, and the transactions.
    pub fn scanned(&mut self, scan: Scan) {
        self.scanning = false;
        match scan.report {
            Ok(report) => self.report = Some(report),
            Err(e) => {
                self.report = None;
                self.status = Some(format!("The checks could not run: {e}"));
            }
        }
        self.refilter();

        let old_row = self.plan_row_key(self.selected(Screen::Fixes));
        let kept: Vec<RowKey> = match &self.plan {
            Some(Ok(view)) => self.chosen.iter().map(|&i| view.item_key(i)).collect(),
            _ => Vec::new(),
        };
        self.chosen.clear();
        if let Ok(view) = &scan.plan {
            for item in 0..view.plan.items().len() {
                if view.plan.items()[item].is_guided() && kept.contains(&view.item_key(item)) {
                    self.chosen.insert(item);
                }
            }
            self.plan_rows = view.rows();
        } else {
            self.plan_rows = Vec::new();
        }
        self.plan = Some(scan.plan);
        let found = old_row.and_then(|old| {
            (0..self.plan_rows.len()).find(|&i| self.plan_row_key(i).as_ref() == Some(&old))
        });
        self.selected[Screen::Fixes.index()] = found.unwrap_or(0);

        let old_txid = self.history.as_ref().ok().and_then(|txs| {
            txs.get(self.selected(Screen::History))
                .map(|tx| tx.txid.clone())
        });
        self.history = scan.history;
        let found = match (&self.history, old_txid) {
            (Ok(txs), Some(old)) => txs.iter().position(|tx| tx.txid == old),
            _ => None,
        };
        self.selected[Screen::History.index()] = found.unwrap_or(0);
    }

    /// What identifies a Plan row across plans: its text without the
    /// choice mark, and how many rows with the same text come before it
    /// (one fix listed under two changes reads the same twice).
    fn plan_row_key(&self, at: usize) -> Option<(String, usize)> {
        let Some(Ok(view)) = &self.plan else {
            return None;
        };
        if at >= self.plan_rows.len() {
            return None;
        }
        let unmarked = BTreeSet::new();
        let label = |i: usize| view.label(&self.plan_rows[i], &unmarked);
        let text = label(at);
        let before = (0..at).filter(|&i| label(i) == text).count();
        Some((text, before))
    }

    /// The Findings row selected, if any.
    pub fn finding_row(&self) -> Option<&Row> {
        self.rows.get(self.selected(Screen::Findings))
    }

    /// The detail of the selected Findings row.
    pub fn detail(&self) -> String {
        self.finding_row()
            .map(|row| model::detail(&self.shown, row))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_take_only_y() {
        let mut app = App::new(None);
        app.scanning = false;
        app.screen = Screen::Fixes;
        app.plan = None;
        app.question = Some(Question::Apply);
        assert_eq!(app.key(Key::Char('n')), Command::Nothing);
        assert!(app.question.is_none());
        app.question = Some(Question::Undo("t1".into()));
        assert_eq!(app.key(Key::Esc), Command::Nothing);
        app.question = Some(Question::Undo("t1".into()));
        assert_eq!(app.key(Key::Char('Y')), Command::Undo("t1".into()));
        app.question = Some(Question::Apply);
        assert_eq!(app.key(Key::Char('q')), Command::Nothing);
    }

    #[test]
    fn escape_never_quits_and_the_overlay_eats_one_key() {
        let mut app = App::new(None);
        app.scanning = false;
        assert_eq!(app.key(Key::Esc), Command::Nothing);
        app.key(Key::Char('?'));
        assert!(app.overlay);
        assert_eq!(app.key(Key::Char('q')), Command::Nothing);
        assert!(!app.overlay);
        assert_eq!(app.key(Key::Char('q')), Command::Quit(0));
        assert_eq!(app.key(Key::Interrupt), Command::Quit(130));
    }

    #[test]
    fn a_result_stays_until_the_selection_moves() {
        let mut app = App::new(None);
        app.scanning = false;
        app.screen = Screen::History;
        let tx = |txid: &str| Transaction {
            txid: txid.into(),
            state: doctor_core::fix::TxState::Applied,
            ids: Vec::new(),
            paths: Vec::new(),
        };
        app.history = Ok(vec![tx("t1"), tx("t2")]);
        app.set_result(Screen::History, vec!["transaction t1 undone".into()]);
        app.key(Key::Up);
        app.key(Key::Home);
        app.key(Key::Char('2'));
        app.key(Key::Char('3'));
        assert!(app.result(Screen::History).is_some());
        app.key(Key::Down);
        assert_eq!(app.selected(Screen::History), 1);
        assert!(app.result(Screen::History).is_none());
    }

    #[test]
    fn digits_switch_screens() {
        let mut app = App::new(None);
        app.scanning = false;
        app.key(Key::Char('3'));
        assert_eq!(app.screen, Screen::History);
        app.key(Key::Char('2'));
        assert_eq!(app.screen, Screen::Fixes);
        app.key(Key::Char('1'));
        assert_eq!(app.screen, Screen::Findings);
    }
}
