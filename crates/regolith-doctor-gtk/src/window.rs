//! The window: three pages (findings, fixes, history) under one header,
//! every control named for assistive technology. Scans, applies and
//! undos run one at a time, off the main loop.
//!
//! The lists are list boxes, which make a widget for every row, so that
//! assistive technology reaches all rows and not only those on screen.
//! The findings list is a list box over a tree model whose group rows
//! carry a tree expander.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use doctor_core::fix::{Plan, Transaction};
use doctor_core::{Finding, Registry, Report, Session};
use gtk::prelude::*;
use gtk::{gio, glib, pango};

use crate::doctor::{Planned, Scan, Target};
use crate::view::{self, Detail, Filter, Grouping, Key, Row};

/// The window's title and its name on the accessibility bus.
const TITLE: &str = "Regolith Doctor";

/// The GTK application id: the Wayland app id, and the name of the desktop
/// entry in `data/` that launchers show.
pub const APP_ID: &str = "org.regolith.Doctor";

/// Runs the application until its window is closed; returns the exit
/// status of the main loop.
pub fn run(target: Target, session: Option<Session>) -> u8 {
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let target = Arc::new(target);
    app.connect_activate(move |app| {
        // One window per process.
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        Ui::build(app, Arc::clone(&target), session);
    });
    app.run_with_args::<&str>(&[]).into()
}

/// A row of the findings list: a group, or one row inside a group.
enum Node {
    Group { label: String, rows: Vec<Row> },
    Row(Row),
}

impl Node {
    fn label(&self) -> &str {
        match self {
            Node::Group { label, .. } => label,
            Node::Row(row) => &row.label,
        }
    }
}

/// Work for the background, done one job at a time in order.
enum Job {
    Scan,
    Apply(Arc<Planned>, Vec<usize>),
    Undo(Option<String>),
}

/// What the window shows and is doing.
struct State {
    report: Report,
    tree: Option<gtk::TreeListModel>,
    planned: Result<Arc<Planned>, String>,
    patches: Vec<String>,
    guided: Vec<(usize, gtk::ToggleButton)>,
    history: Vec<Transaction>,
    filter: Filter,
    grouping: Grouping,
    selected: Option<Key>,
    queue: VecDeque<Job>,
    busy: bool,
    scanning: bool,
    rebuilding: bool,
}

/// The labels and lists of the detail area.
struct DetailArea {
    check: gtk::Label,
    severity: gtk::Label,
    sessions: gtk::Label,
    message: gtk::Label,
    evidence: gtk::ListBox,
    fixes: gtk::ListBox,
    explanation: gtk::TextBuffer,
}

struct Ui {
    target: Arc<Target>,
    registry: Registry,
    rescan: gtk::Button,
    undo: gtk::Button,
    summary: gtk::Label,
    findings: gtk::ListBox,
    detail: DetailArea,
    changes: gtk::ListBox,
    patch: gtk::TextBuffer,
    guided: gtk::ListBox,
    manual: gtk::ListBox,
    apply: gtk::Button,
    apply_result: gtk::Label,
    transactions: gtk::ListBox,
    undo_result: gtk::Label,
    state: RefCell<State>,
}

/// Sets a widget's accessible name.
fn name(widget: &impl IsA<gtk::Accessible>, label: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(label)]);
}

/// The name of the labels that show an outcome.
const RESULT: &str = "Result";

/// Shows an outcome. A label names itself after its text whenever the
/// text changes, so the name is given back afterwards.
fn show_result(label: &gtk::Label, text: &str) {
    label.set_text(text);
    name(label, RESULT);
}

/// A label for text that may be long: wrapped, left-aligned.
fn text_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .build()
}

/// A list named for assistive technology; with `selectable`, at most one
/// row is selected, and none at first.
fn list(label: &str, selectable: bool) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .selection_mode(if selectable {
            gtk::SelectionMode::Single
        } else {
            gtk::SelectionMode::None
        })
        .build();
    name(&list, label);
    list
}

/// A list row showing `text`, named by it.
fn text_row(text: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::builder().child(&text_label(text)).build();
    name(&row, text);
    row
}

/// Replaces every row of a list with rows showing `rows`.
fn set_rows(list: &gtk::ListBox, rows: &[String]) {
    list.remove_all();
    for text in rows {
        list.append(&text_row(text));
    }
}

/// The index of a list's selected row.
fn selected_index(list: &gtk::ListBox) -> Option<usize> {
    list.selected_row()
        .and_then(|row| usize::try_from(row.index()).ok())
}

fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(child)
        .hexpand(true)
        .vexpand(true)
        .build()
}

/// A read-only text area with an accessible name.
fn text_view(label: &str) -> gtk::TextView {
    let view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .build();
    name(&view, label);
    view
}

/// A group of toggle buttons of which exactly one is pressed.
fn toggle_group(labels: &[&str]) -> Vec<gtk::ToggleButton> {
    let buttons: Vec<gtk::ToggleButton> = labels
        .iter()
        .map(|label| gtk::ToggleButton::with_label(label))
        .collect();
    for button in &buttons[1..] {
        button.set_group(Some(&buttons[0]));
    }
    buttons
}

/// A row of linked buttons.
fn linked(buttons: &[gtk::ToggleButton]) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("linked");
    for button in buttons {
        row.append(button);
    }
    row
}

impl Ui {
    fn build(app: &gtk::Application, target: Arc<Target>, session: Option<Session>) {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title(TITLE)
            .default_width(1100)
            .default_height(760)
            .build();

        // Header.
        let rescan = gtk::Button::with_label("Rescan");
        let sessions = toggle_group(&["Both sessions", "i3", "sway"]);
        let session_values = [None, Some(Session::I3), Some(Session::Sway)];
        let groupings = toggle_group(&["By area", "By severity"]);
        let info = gtk::Switch::builder()
            .active(true)
            .valign(gtk::Align::Center)
            .build();
        name(&info, "Show info findings");
        let summary = gtk::Label::builder().xalign(0.0).hexpand(true).build();
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.append(&rescan);
        header.append(&linked(&sessions));
        header.append(&linked(&groupings));
        header.append(&gtk::Label::new(Some("Show info findings")));
        header.append(&info);
        header.append(&summary);

        // Findings page.
        let findings = list("Findings", true);
        let detail_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        name(&detail_box, "Detail");
        let detail = DetailArea {
            check: text_label(""),
            severity: text_label(""),
            sessions: text_label(""),
            message: text_label(""),
            evidence: list("Evidence", false),
            fixes: list("Fix proposals", false),
            explanation: gtk::TextBuffer::new(None),
        };
        detail.check.add_css_class("heading");
        let explanation = text_view("Explanation");
        explanation.set_buffer(Some(&detail.explanation));
        explanation.set_vexpand(true);
        detail_box.append(&detail.check);
        detail_box.append(&detail.severity);
        detail_box.append(&detail.sessions);
        detail_box.append(&detail.message);
        detail_box.append(&detail.evidence);
        detail_box.append(&detail.fixes);
        detail_box.append(&explanation);
        let findings_page = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&scrolled(&findings))
            .end_child(&scrolled(&detail_box))
            .position(520)
            .build();

        // Fixes page.
        let changes = list("Changes", true);
        let patch_view = text_view("Patch");
        let patch = patch_view.buffer();
        let guided = list("Guided fixes", false);
        let manual = list("Manual items", false);
        let apply = gtk::Button::with_label("Apply");
        let apply_result = text_label("");
        name(&apply_result, RESULT);
        let fixes_left = gtk::Box::new(gtk::Orientation::Vertical, 8);
        fixes_left.append(&gtk::Label::new(Some("Planned changes")));
        fixes_left.append(&scrolled(&changes));
        fixes_left.append(&gtk::Label::new(Some("Guided fixes to apply")));
        fixes_left.append(&guided);
        fixes_left.append(&gtk::Label::new(Some("To do by hand")));
        fixes_left.append(&scrolled(&manual));
        fixes_left.append(&apply);
        fixes_left.append(&apply_result);
        let fixes_page = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&fixes_left)
            .end_child(&scrolled(&patch_view))
            .position(520)
            .build();

        // History page.
        let transactions = list("Transactions", true);
        let undo = gtk::Button::with_label("Undo");
        let undo_result = text_label("");
        name(&undo_result, RESULT);
        let history_page = gtk::Box::new(gtk::Orientation::Vertical, 8);
        history_page.append(&scrolled(&transactions));
        history_page.append(&undo);
        history_page.append(&undo_result);

        let stack = gtk::Stack::new();
        stack.add_titled(&findings_page, Some("findings"), "Findings");
        stack.add_titled(&fixes_page, Some("fixes"), "Fixes");
        stack.add_titled(&history_page, Some("history"), "History");
        let switcher = gtk::StackSwitcher::builder()
            .stack(&stack)
            .halign(gtk::Align::Center)
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        content.append(&switcher);
        content.append(&header);
        content.append(&stack);
        window.set_child(Some(&content));

        let pressed = session_values
            .iter()
            .position(|s| *s == session)
            .unwrap_or_default();
        sessions[pressed].set_active(true);
        groupings[0].set_active(true);

        let ui = Rc::new(Ui {
            target,
            registry: doctor_checks::registry(),
            rescan: rescan.clone(),
            undo: undo.clone(),
            summary,
            findings: findings.clone(),
            detail,
            changes: changes.clone(),
            patch,
            guided,
            manual,
            apply: apply.clone(),
            apply_result,
            transactions: transactions.clone(),
            undo_result,
            state: RefCell::new(State {
                report: Report::default(),
                tree: None,
                planned: Err(String::new()),
                patches: Vec::new(),
                guided: Vec::new(),
                history: Vec::new(),
                filter: Filter {
                    session,
                    info: true,
                },
                grouping: Grouping::Area,
                selected: None,
                queue: VecDeque::new(),
                busy: false,
                scanning: false,
                rebuilding: false,
            }),
        });

        let weak = Rc::downgrade(&ui);
        rescan.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                if !ui.state.borrow().busy {
                    ui.enqueue(Job::Scan);
                }
            }
        });
        for (button, value) in sessions.iter().zip(session_values) {
            let weak = Rc::downgrade(&ui);
            button.connect_toggled(move |button| {
                if let (true, Some(ui)) = (button.is_active(), weak.upgrade()) {
                    ui.state.borrow_mut().filter.session = value;
                    ui.show_findings();
                }
            });
        }
        for (button, value) in groupings.iter().zip([Grouping::Area, Grouping::Severity]) {
            let weak = Rc::downgrade(&ui);
            button.connect_toggled(move |button| {
                if let (true, Some(ui)) = (button.is_active(), weak.upgrade()) {
                    ui.state.borrow_mut().grouping = value;
                    ui.show_findings();
                }
            });
        }
        let weak = Rc::downgrade(&ui);
        info.connect_active_notify(move |switch| {
            if let Some(ui) = weak.upgrade() {
                ui.state.borrow_mut().filter.info = switch.is_active();
                ui.show_findings();
            }
        });
        let weak = Rc::downgrade(&ui);
        findings.connect_row_selected(move |_, _| {
            if let Some(ui) = weak.upgrade() {
                ui.selection_changed();
            }
        });
        let weak = Rc::downgrade(&ui);
        changes.connect_row_selected(move |list, _| {
            if let Some(ui) = weak.upgrade() {
                let state = ui.state.borrow();
                let text = selected_index(list)
                    .and_then(|i| state.patches.get(i))
                    .map_or("", String::as_str);
                ui.patch.set_text(text);
            }
        });
        let weak = Rc::downgrade(&ui);
        apply.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.apply_clicked();
            }
        });
        let weak = Rc::downgrade(&ui);
        undo.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                let txid = {
                    let state = ui.state.borrow();
                    // A second click while the first undo runs would undo
                    // one more transaction than the user saw.
                    if state.busy {
                        return;
                    }
                    selected_index(&ui.transactions)
                        .and_then(|i| state.history.get(i))
                        .map(|tx| tx.txid.clone())
                };
                ui.enqueue(Job::Undo(txid));
            }
        });

        // The window keeps the interface alive until it is closed.
        let keep = RefCell::new(Some(Rc::clone(&ui)));
        window.connect_destroy(move |_| {
            keep.borrow_mut().take();
        });
        ui.show_findings();
        window.present();
        ui.enqueue(Job::Scan);
    }

    /// Queues a job and starts working through the queue unless that is
    /// already happening.
    fn enqueue(self: &Rc<Self>, job: Job) {
        let start = {
            let mut state = self.state.borrow_mut();
            state.queue.push_back(job);
            !std::mem::replace(&mut state.busy, true)
        };
        if start {
            self.set_sensitive();
            glib::spawn_future_local(Rc::clone(self).work());
        }
    }

    async fn work(self: Rc<Self>) {
        loop {
            let job = self.state.borrow_mut().queue.pop_front();
            match job {
                None => break,
                Some(Job::Scan) => self.scan().await,
                Some(Job::Apply(planned, chosen)) => {
                    let target = Arc::clone(&self.target);
                    let lines = gio::spawn_blocking(move || target.apply(&planned.plan, &chosen))
                        .await
                        .unwrap_or_else(|_| {
                            vec!["refused: the fix failed unexpectedly".to_owned()]
                        });
                    show_result(&self.apply_result, &lines.join("\n"));
                    self.scan().await;
                }
                Some(Job::Undo(txid)) => {
                    let target = Arc::clone(&self.target);
                    let line = gio::spawn_blocking(move || target.undo(txid.as_deref()))
                        .await
                        .unwrap_or_else(|_| "refused: the undo failed unexpectedly".to_owned());
                    show_result(&self.undo_result, &line);
                    self.scan().await;
                }
            }
        }
        self.state.borrow_mut().busy = false;
        self.set_sensitive();
    }

    /// Rescan, Apply and Undo cannot be activated while work is in
    /// progress.
    fn set_sensitive(&self) {
        let busy = self.state.borrow().busy;
        self.rescan.set_sensitive(!busy);
        self.apply.set_sensitive(!busy);
        self.undo.set_sensitive(!busy);
    }

    async fn scan(&self) {
        self.state.borrow_mut().scanning = true;
        self.summary.set_text("Scanning…");
        let target = Arc::clone(&self.target);
        let scan = gio::spawn_blocking(move || target.scan()).await;
        self.state.borrow_mut().scanning = false;
        match scan {
            Ok(scan) => self.show_scan(scan),
            Err(_) => self.show_findings(),
        }
    }

    /// Shows a new scan: the findings with the selection kept where the
    /// finding still exists, and a fresh plan and history.
    fn show_scan(&self, scan: Scan) {
        let Scan {
            report,
            plan,
            history,
        } = scan;
        let rows: Vec<String> = history.iter().map(view::transaction_row).collect();
        {
            let mut state = self.state.borrow_mut();
            state.report = report;
            state.history = history;
        }
        self.show_findings();
        self.show_plan(plan);
        set_rows(&self.transactions, &rows);
    }

    /// Shows the fix plan; no change is selected and no guided fix chosen.
    fn show_plan(&self, plan: Result<Planned, String>) {
        let (changes, patches, manual, guided) = match &plan {
            Ok(planned) => {
                let items = planned.plan.items();
                let guided: Vec<(usize, String)> = planned
                    .plan
                    .confirmation_order()
                    .into_iter()
                    .filter(|&i| items[i].is_guided())
                    .map(|i| {
                        let path = items[i].paths().first().map(|p| p.to_string());
                        let id = items[i].finding.id;
                        (i, format!("{id}: {}", path.unwrap_or_default()))
                    })
                    .collect();
                (
                    planned.changes.iter().map(view::change_row).collect(),
                    Plan::file_diffs(&planned.changes)
                        .iter()
                        .map(|diff| String::from_utf8_lossy(diff).into_owned())
                        .collect(),
                    planned
                        .plan
                        .manual_docs()
                        .iter()
                        .map(view::manual_row)
                        .collect(),
                    guided,
                )
            }
            Err(message) => {
                show_result(&self.apply_result, message);
                (Vec::new(), Vec::new(), Vec::new(), Vec::new())
            }
        };
        self.guided.remove_all();
        let toggles: Vec<(usize, gtk::ToggleButton)> = guided
            .into_iter()
            .map(|(index, label)| {
                let toggle = gtk::ToggleButton::with_label(&label);
                self.guided.append(&toggle);
                (index, toggle)
            })
            .collect();
        {
            let mut state = self.state.borrow_mut();
            state.patches = patches;
            state.guided = toggles;
            state.planned = plan.map(Arc::new);
        }
        set_rows(&self.changes, &changes);
        self.patch.set_text("");
        set_rows(&self.manual, &manual);
    }

    fn apply_clicked(self: &Rc<Self>) {
        let job = {
            let state = self.state.borrow();
            if state.busy {
                return;
            }
            match &state.planned {
                Ok(planned) => {
                    let chosen = state
                        .guided
                        .iter()
                        .filter(|(_, toggle)| toggle.is_active())
                        .map(|(index, _)| *index)
                        .collect();
                    Job::Apply(Arc::clone(planned), chosen)
                }
                Err(message) => {
                    show_result(&self.apply_result, message);
                    return;
                }
            }
        };
        self.enqueue(job);
    }

    /// Rebuilds the findings list for the current report, filter and
    /// grouping, every group expanded, keeping the selected finding when
    /// it is still shown.
    fn show_findings(&self) {
        let (groups, summary, wanted) = {
            let state = self.state.borrow();
            let shown = view::shown(&state.report, &self.registry, state.filter);
            let groups = view::groups(
                &shown,
                state.grouping,
                &state.report.skipped,
                &state.report.failures,
            );
            let summary = if state.scanning {
                "Scanning…".to_owned()
            } else {
                view::summary(&shown)
            };
            (groups, summary, state.selected.clone())
        };
        self.summary.set_text(&summary);
        let root = gio::ListStore::new::<glib::BoxedAnyObject>();
        for group in groups {
            root.append(&glib::BoxedAnyObject::new(Node::Group {
                label: group.label,
                rows: group.rows,
            }));
        }
        let tree = tree_model(&root);
        self.state.borrow_mut().rebuilding = true;
        self.findings.bind_model(Some(&tree), finding_row);
        let position = wanted.and_then(|key| {
            (0..tree.n_items())
                .find(|&i| finding_at(&tree, i).is_some_and(|finding| Key::of(&finding) == key))
        });
        let row = position.and_then(|p| self.findings.row_at_index(i32::try_from(p).ok()?));
        self.findings.select_row(row.as_ref());
        {
            let mut state = self.state.borrow_mut();
            state.tree = Some(tree);
            state.rebuilding = false;
        }
        self.selection_changed();
    }

    /// Shows the detail of the selected row and remembers the finding.
    fn selection_changed(&self) {
        if self.state.borrow().rebuilding {
            return;
        }
        let finding = {
            let state = self.state.borrow();
            state.tree.as_ref().and_then(|tree| {
                let position = u32::try_from(selected_index(&self.findings)?).ok()?;
                finding_at(tree, position)
            })
        };
        self.state.borrow_mut().selected = finding.as_ref().map(Key::of);
        let detail = finding.as_ref().map(Detail::of).unwrap_or_default();
        let area = &self.detail;
        area.check.set_text(&detail.check);
        area.severity.set_text(&detail.severity);
        area.sessions.set_text(&detail.sessions);
        area.message.set_text(&detail.message);
        set_rows(&area.evidence, &detail.evidence);
        set_rows(&area.fixes, &detail.fixes);
        area.explanation.set_text(&detail.explanation);
    }
}

/// A tree over the groups of `root`, every group expanded.
fn tree_model(root: &gio::ListStore) -> gtk::TreeListModel {
    gtk::TreeListModel::new(root.clone(), false, true, |item| {
        let object = item.downcast_ref::<glib::BoxedAnyObject>()?;
        let node = object.borrow::<Node>();
        let Node::Group { rows, .. } = &*node else {
            return None;
        };
        let children = gio::ListStore::new::<glib::BoxedAnyObject>();
        for row in rows {
            children.append(&glib::BoxedAnyObject::new(Node::Row(row.clone())));
        }
        Some(children.upcast())
    })
}

/// The finding of the row at `position`, if that row shows one.
fn finding_at(tree: &gtk::TreeListModel, position: u32) -> Option<Finding> {
    let row = tree.row(position)?;
    let object = row.item().and_downcast::<glib::BoxedAnyObject>()?;
    let node = object.borrow::<Node>();
    match &*node {
        Node::Row(row) => row.finding.clone(),
        Node::Group { .. } => None,
    }
}

/// A row of the findings list, named by its label: a group row holds an
/// expander with its label, a row inside a group an indented label.
fn finding_row(item: &glib::Object) -> gtk::Widget {
    let tree_row = item.downcast_ref::<gtk::TreeListRow>();
    let label = tree_row
        .and_then(|row| row.item())
        .and_downcast::<glib::BoxedAnyObject>()
        .map(|object| object.borrow::<Node>().label().to_owned())
        .unwrap_or_default();
    let row = gtk::ListBoxRow::new();
    match tree_row.filter(|row| row.is_expandable()) {
        Some(tree_row) => {
            let expander = gtk::TreeExpander::new();
            expander.set_child(Some(&text_label(&label)));
            expander.set_list_row(Some(tree_row));
            row.set_child(Some(&expander));
        }
        None => {
            let child = text_label(&label);
            child.set_margin_start(24);
            row.set_child(Some(&child));
        }
    }
    name(&row, &label);
    row.upcast()
}
