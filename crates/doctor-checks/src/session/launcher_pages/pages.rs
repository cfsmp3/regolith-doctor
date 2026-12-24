//! Page file precedence and visibility in each launcher search path.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry as CacheEntry};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use doctor_core::gsettings::keyfile::{self, Entry};
use doctor_core::session::desktop::{string_list, unescape};
use doctor_core::session::{DEFAULT_CONFIG_DIRS, SessionModel, dir_list, env::Scope, join};
use doctor_core::{
    CheckError, Evidence, FileKind, Finding, FixClass, FsError, RootFs, Session, Severity,
};

use super::{Marker, Model, PAGES, config_home};

const BUILTINS: [&str; 7] = [
    "apps",
    "terminal",
    "notifications",
    "keybindings",
    "textlist",
    "windows",
    "tracker",
];
const PANELS: [&str; 3] = ["wifi", "bluetooth", "power"];
const CONTENT: [&str; 3] = ["Apps", "Items", "ItemsCommand"];

fn builtin(id: &str, panels: bool) -> bool {
    BUILTINS.contains(&id) || (panels && PANELS.contains(&id))
}

fn page_id(filename: &OsStr) -> Option<String> {
    let stem = filename.as_encoded_bytes().strip_suffix(b".page")?;
    if stem.is_empty()
        || !stem
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(
        stem.iter()
            .map(|byte| char::from(byte.to_ascii_lowercase()))
            .collect(),
    )
}

#[derive(Clone, Debug)]
struct Problem {
    reason: &'static str,
    lines: Vec<u32>,
}

impl Problem {
    fn file(reason: &'static str) -> Self {
        Self {
            reason,
            lines: Vec::new(),
        }
    }

    fn evidence(&self, path: &str) -> Vec<Evidence> {
        if self.lines.is_empty() {
            return vec![Evidence::file(path).with_note(self.reason)];
        }
        self.lines
            .iter()
            .map(|&line| Evidence::file(path).at_line(line).with_note(self.reason))
            .collect()
    }
}

#[derive(Clone, Debug)]
struct Page {
    only: Option<Entry>,
    not: Option<Entry>,
}

impl Page {
    fn parse(bytes: &[u8]) -> Result<Self, Problem> {
        let mut groups = std::str::from_utf8(bytes)
            .ok()
            .and_then(keyfile::parse)
            .ok_or_else(|| Problem::file("Invalid key file"))?;
        let mut keys = groups
            .remove("Ilia Page")
            .ok_or_else(|| Problem::file("Missing [Ilia Page] group"))?;
        let name = keys
            .get("Name")
            .ok_or_else(|| Problem::file("Missing Name"))?;
        if unescape(&name.value).trim().is_empty() {
            return Err(Problem {
                reason: "Blank Name",
                lines: vec![name.line],
            });
        }
        let content: Vec<_> = CONTENT
            .iter()
            .filter_map(|key| keys.get(*key).map(|entry| entry.line))
            .collect();
        if content.len() != 1 {
            return Err(Problem {
                reason: "Expected exactly one of Apps, Items and ItemsCommand",
                lines: content,
            });
        }
        Ok(Self {
            only: keys.remove("OnlyShowIn"),
            not: keys.remove("NotShowIn"),
        })
    }

    fn hidden_by(&self, session: Session) -> Option<&Entry> {
        let wm = session.to_string();
        let list = |entry: &Entry| {
            string_list(&entry.value)
                .into_iter()
                .map(|item| item.to_ascii_lowercase())
                .collect::<Vec<_>>()
        };
        if let Some(only) = &self.only {
            let names = list(only);
            if !names.is_empty() && !names.contains(&wm) {
                return Some(only);
            }
        }
        self.not.as_ref().filter(|entry| list(entry).contains(&wm))
    }
}

struct Winner {
    dir: usize,
    from_home: bool,
    path: String,
    usable: Result<Page, Problem>,
}

struct Search<'a> {
    fs: &'a RootFs,
    session: Session,
    marker: &'static str,
    panels: bool,
    files: &'a mut BTreeMap<PathBuf, Result<Page, Problem>>,
    winners: BTreeMap<String, Winner>,
    findings: Vec<Finding>,
}

impl Search<'_> {
    fn warn(&mut self, severity: Severity, message: String, mut evidence: Vec<Evidence>) {
        evidence.push(Evidence::file(self.marker).with_note("ilia supports page files"));
        self.findings.push(super::super::finding(
            PAGES,
            severity,
            &[self.session],
            message,
            evidence,
            FixClass::ReportOnly,
            "Review the page file or binding in the evidence.",
        ));
    }

    fn read(&mut self, path: &Path) -> Result<Result<Page, Problem>, FsError> {
        // Sessions with overlapping search paths use the same parsed file.
        let value = match self.files.entry(path.to_owned()) {
            CacheEntry::Occupied(entry) => entry.into_mut(),
            CacheEntry::Vacant(entry) => entry.insert(self.fs.read(path)?.map_or_else(
                || Err(Problem::file("Page file is absent")),
                |bytes| Page::parse(&bytes),
            )),
        };
        Ok(value.clone())
    }

    fn directory(&mut self, dir: &str, position: usize, from_home: bool) -> Result<(), FsError> {
        for name in self.fs.read_dir_names(dir)? {
            let path = Path::new(dir).join(&name);
            if !name.as_encoded_bytes().ends_with(b".page")
                || self.fs.kind(&path)? != FileKind::File
            {
                continue;
            }
            let display = path.to_string_lossy();
            let Some(id) = page_id(&name) else {
                self.warn(
                    Severity::Warning,
                    format!("Invalid page name: {display}"),
                    vec![Evidence::file(display.as_ref())],
                );
                continue;
            };
            if builtin(&id, self.panels) {
                self.warn(
                    Severity::Warning,
                    format!("{id} is a built-in page name"),
                    vec![Evidence::file(display.as_ref())],
                );
                continue;
            }
            if self.winners.contains_key(&id) {
                self.claimed(&id, position, &path)?;
            } else {
                let usable = self.read(&path)?;
                if let Err(problem) = &usable {
                    self.warn(
                        Severity::Warning,
                        format!("ilia skips {id}: {}", problem.reason),
                        problem.evidence(&display),
                    );
                }
                self.winners.insert(
                    id,
                    Winner {
                        dir: position,
                        from_home,
                        path: display.into_owned(),
                        usable,
                    },
                );
            }
        }
        Ok(())
    }

    fn claimed(&mut self, id: &str, position: usize, path: &Path) -> Result<(), FsError> {
        let winner = &self.winners[id];
        let evidence = vec![
            Evidence::file(path.to_string_lossy().as_ref()),
            Evidence::file(&winner.path),
        ];
        if winner.dir == position {
            self.warn(
                Severity::Warning,
                format!("Duplicate page id {id} in the same directory"),
                evidence,
            );
            return Ok(());
        }
        let severity = match (&winner.usable, winner.from_home) {
            (Err(_), _) => Severity::Warning,
            (Ok(_), true) => Severity::Info,
            (Ok(_), false) => return Ok(()),
        };
        if self.read(path)?.is_ok() {
            let message = if severity == Severity::Warning {
                format!("The unusable winning page {id} hides a usable page")
            } else {
                format!("The user page {id} shadows a usable page farther down the search path")
            };
            self.warn(severity, message, evidence);
        }
        Ok(())
    }

    fn bindings(&mut self, bound: &super::BoundPages, known_search: bool) {
        for (id, binding) in bound {
            if builtin(id, self.panels) {
                continue;
            }
            let mut evidence = binding.clone();
            let message = match self.winners.get(id) {
                Some(Winner {
                    path,
                    usable: Ok(page),
                    ..
                }) => {
                    let Some(key) = page.hidden_by(self.session) else {
                        continue;
                    };
                    evidence.push(
                        Evidence::file(path)
                            .at_line(key.line)
                            .with_note("Window-manager visibility"),
                    );
                    format!("The bound ilia page {id} is hidden under {}", self.session)
                }
                Some(Winner {
                    path,
                    usable: Err(problem),
                    ..
                }) => {
                    evidence.extend(problem.evidence(path));
                    format!("The bound ilia page {id} has no usable winning file")
                }
                None if known_search => format!("The bound ilia page {id} has no page file"),
                None => continue,
            };
            self.warn(Severity::Warning, message, evidence);
        }
    }
}

fn directories(home: Option<&str>, session: &SessionModel) -> (Vec<(String, bool)>, bool) {
    let scope = session.env.scope(Scope::WindowManager);
    let mut entries = Vec::new();
    if let Some(home) = config_home(home, session, Scope::WindowManager) {
        entries.push((join(&home, "ilia/pages"), true));
    }
    let configured = scope.get("XDG_CONFIG_DIRS");
    let value = configured
        .and_then(|var| var.value.text())
        .filter(|value| !value.is_empty());
    entries.extend(
        dir_list(value.unwrap_or(DEFAULT_CONFIG_DIRS))
            .into_iter()
            .map(|dir| (join(&dir, "ilia/pages"), false)),
    );
    let mut seen = BTreeSet::new();
    entries.retain(|(path, _)| seen.insert(path.clone()));
    let known = ["XDG_CONFIG_HOME", "XDG_CONFIG_DIRS"]
        .iter()
        .all(|key| scope.get(*key).is_none_or(|var| var.value.text().is_some()));
    (entries, known)
}

pub(super) fn findings(model: &Model) -> Result<Vec<Finding>, CheckError> {
    let markers = model.markers()?;
    let Some(marker) = markers.path(Marker::Pages) else {
        return Ok(Vec::new());
    };
    let panels = markers.path(Marker::Panels).is_some();
    let mut files = BTreeMap::new();
    let mut findings = Vec::new();
    for session in model.sessions() {
        let (dirs, known) = directories(model.world.inputs.home.as_deref(), session);
        let mut search = Search {
            fs: model.fs(),
            session: session.spec.session,
            marker,
            panels,
            files: &mut files,
            winners: BTreeMap::new(),
            findings: Vec::new(),
        };
        for (position, (dir, user)) in dirs.iter().enumerate() {
            search.directory(dir, position, *user)?;
        }
        search.bindings(model.bound(session.spec.session), known);
        findings.extend(search.findings);
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn byte_order_claims_only_valid_nonbuiltin_ids() {
        let tree = TempTree::new();
        tree.file("/u/Tools.page", "[Ilia Page]\nName=tools\nItems=one\n")
            .file("/u/tools.page", "invalid")
            .file("/u/TRACKER.page", "invalid")
            .file("/u/sp ace.page", "invalid")
            .file("/s/tracker.page", "invalid")
            .file("/s/TOOLS.page", "[Ilia Page]\nName=later\nItems=one\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let mut files = BTreeMap::new();
        let mut search = Search {
            fs: &fs,
            session: Session::I3,
            marker: super::super::ILIA,
            panels: false,
            files: &mut files,
            winners: BTreeMap::new(),
            findings: Vec::new(),
        };
        search.directory("/u", 0, true).unwrap();
        search.directory("/s", 1, false).unwrap();
        assert_eq!(search.winners.len(), 1);
        assert_eq!(search.winners["tools"].path, "/u/Tools.page");
        assert!(!search.files.contains_key(Path::new("/u/tools.page")));
        assert_eq!(search.findings.len(), 5);
        assert_eq!(page_id(OsStr::new("A_2-z.page")).as_deref(), Some("a_2-z"));
        assert_eq!(page_id(OsStr::new(".page")), None);
    }

    #[test]
    fn visibility_compares_the_window_manager_in_the_parsed_lists() {
        let page = Page::parse(b"[Ilia Page]\nName=x\nItems=x\nOnlyShowIn=other;SWAY;\n").unwrap();
        assert_eq!(page.hidden_by(Session::I3).unwrap().line, 4);
        assert!(page.hidden_by(Session::Sway).is_none());
        let page = Page::parse(b"[Ilia Page]\nName=x\nApps=x\nNotShowIn=other;I3;\n").unwrap();
        assert_eq!(page.hidden_by(Session::I3).unwrap().line, 4);
        assert!(page.hidden_by(Session::Sway).is_none());
        let page =
            Page::parse(b"[Ilia Page]\nName=x\nApps=x\nOnlyShowIn=I3;sway;\nNotShowIn=i3;\n")
                .unwrap();
        assert_eq!(page.hidden_by(Session::I3).unwrap().line, 5);
        assert!(page.hidden_by(Session::Sway).is_none());
    }
}
