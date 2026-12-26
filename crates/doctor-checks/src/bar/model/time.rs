use doctor_core::fix::Proposal;
use doctor_core::gsettings::Origin;
use doctor_core::gvariant::Value;
use doctor_core::session::settings::Layer;
use doctor_core::{CheckError, Evidence, FixClass, Session, Severity};

use crate::desktop::{Desktop, at, finding};
use crate::wm_view::split_words;

use super::{BarTime, Mode, Model, regular};

const FORMAT: &str = "i3xrocks.date.format2";
const INTERFACE: &str = "org.gnome.desktop.interface";
const CLOCK_FORMAT: &str = "clock-format";
const HELPER: &str = "/usr/libexec/i3status-rs/regolith-bar-time";
const X11_TIME: &str = "/usr/share/i3xrocks/conf.d/90_time";

pub(super) fn evaluate(
    desktop: &mut Desktop<'_>,
    model: &mut Model,
) -> Result<Vec<Proposal>, CheckError> {
    if !desktop.installed(Session::I3) || !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let x11_has_time = model
        .i3(desktop)?
        .is_some_and(|x11| x11.bar.blocks.iter().any(|block| block.name == "time"));
    let helper = *model
        .time_helper
        .get_or_insert_with(|| regular(&desktop.cx.fs, HELPER));
    let bars = model.sway(desktop)?;
    if bars.is_empty() {
        return Ok(Vec::new());
    }
    let format = user_format(desktop)?;
    let mut out = Vec::new();
    for bar in bars {
        let clocks = Clock::from(&bar.mode);
        let follows = helper
            && clocks.iter().any(|block| block.helper)
            && format.as_ref().is_some_and(|(value, _)| {
                value.as_ref().is_none_or(|value| {
                    desktop
                        .resources(Session::Sway)
                        .get(FORMAT)
                        .is_some_and(|sway| &sway.value == value)
                })
            });
        if let Some((_, evidence)) = &format {
            if x11_has_time && !follows {
                if let Some(clock) = clocks.first() {
                    add(
                        &mut out,
                        Session::Sway,
                        Severity::Warning,
                        "The user time format reaches the X11 bar only",
                        evidence.clone().with_note("x11-only"),
                        clock.evidence.clone(),
                    );
                }
            }
        } else {
            for clock in &clocks {
                if let Some((path, line)) = &clock.format {
                    if desktop.in_home(path) {
                        add(
                            &mut out,
                            Session::I3,
                            Severity::Info,
                            "The user time format reaches the sway bar only",
                            at(path, Some(*line), "sway-only"),
                            at(X11_TIME, None, "the shipped X11 time block"),
                        );
                    }
                }
            }
        }
    }
    Ok(out)
}

fn add(
    out: &mut Vec<Proposal>,
    session: Session,
    severity: Severity,
    message: &str,
    first: Evidence,
    second: Evidence,
) {
    let finding = finding(
        BarTime::ID,
        severity,
        FixClass::ReportOnly,
        &[session],
        message.to_owned(),
        vec![first, second],
        "Use a shared time format for both bars.",
    );
    if !out.iter().any(|proposal| proposal.finding == finding) {
        out.push(Proposal::manual(finding));
    }
}

fn user_format(
    desktop: &mut Desktop<'_>,
) -> Result<Option<(Option<String>, Evidence)>, CheckError> {
    if let Some(assignment) = desktop.resources(Session::I3).get(FORMAT) {
        if assignment.layer == Some(Layer::User) && desktop.in_home(&assignment.path) {
            return Ok(Some((
                Some(assignment.value.clone()),
                at(&assignment.path, Some(assignment.line), FORMAT),
            )));
        }
    }
    let desktops = desktop
        .session(Session::I3)
        .map(|s| s.desktops.clone())
        .unwrap_or_default();
    let settings = desktop.settings()?;
    let Some(schema) = settings.schema(INTERFACE) else {
        return Ok(None);
    };
    let (Some(path), Some(key)) = (&schema.path, schema.keys.get(CLOCK_FORMAT)) else {
        return Ok(None);
    };
    let resolved = settings.resolve(schema, path, key, &desktops);
    Ok(match (resolved.value, resolved.origin) {
        (Value::String(value), Origin::User { path }) if value == "12h" => {
            Some((None, at(&path, None, CLOCK_FORMAT)))
        }
        _ => None,
    })
}

struct Clock {
    helper: bool,
    evidence: Evidence,
    format: Option<(String, u32)>,
}

impl Clock {
    fn from(mode: &Mode) -> Vec<Self> {
        match mode {
            Mode::Whole(config) => config
                .path
                .iter()
                .flat_map(|path| {
                    config.blocks.iter().filter_map(|block| {
                        let format = block
                            .settings
                            .contains_key("format")
                            .then(|| (path.clone(), block.line));
                        Self::block(
                            &block.block,
                            block.string("command"),
                            path,
                            block.line,
                            format,
                        )
                    })
                })
                .collect(),
            Mode::Fragments(merged) => merged
                .blocks
                .iter()
                .filter_map(|block| {
                    let format = block
                        .format
                        .as_ref()
                        .map(|loc| (loc.path.clone(), loc.line));
                    Self::block(
                        block.string("block")?,
                        block.string("command"),
                        &block.source.path,
                        block.source.line,
                        format,
                    )
                })
                .collect(),
            Mode::Unsupported | Mode::Conflict => Vec::new(),
        }
    }

    fn block(
        kind: &str,
        command: Option<&str>,
        path: &str,
        line: u32,
        format: Option<(String, u32)>,
    ) -> Option<Self> {
        let helper = kind == "custom"
            && command.is_some_and(|command| {
                let words = split_words(command);
                words
                    .first()
                    .is_some_and(|word| word.rsplit('/').next() == Some("regolith-bar-time"))
                    && words
                        .get(1)
                        .is_none_or(|arg| matches!(arg.as_str(), "time" | "datetime"))
            });
        (kind == "time" || helper).then(|| Self {
            helper,
            evidence: at(path, Some(line), "the sway clock block"),
            format: format.filter(|_| kind == "time"),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use doctor_core::testutil::{TempTree, gvdb, variant};
    use doctor_core::{Context, RootFs};

    use super::*;

    #[test]
    fn a_home_resource_takes_precedence_over_the_user_clock_setting() {
        const SCHEMAS: &str = "/usr/share/glib-2.0/schemas";
        const KEY: &str = "/org/gnome/desktop/interface/clock-format";
        const DB: &str = "/home/u/.config/dconf/user";
        const RESOURCE: &str = "/home/u/.config/regolith3/Xresources";
        let tree = TempTree::new();
        tree.file(&format!("{SCHEMAS}/gschemas.compiled"), "")
            .file(&format!("{SCHEMAS}/bar-clock.gschema.xml"),
                r#"<schemalist><schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/"><key name="clock-format" type="s"><default>'12h'</default></key></schema></schemalist>"#)
            .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:platform-clock\n")
            .file("/etc/dconf/db/platform-clock", gvdb(&[(KEY, variant(&Value::String("12h".into())))], &[]));
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(PathBuf::from("/home/u"));
        assert!(
            user_format(&mut Desktop::load(&cx).unwrap())
                .unwrap()
                .is_none()
        );

        tree.file(
            DB,
            gvdb(&[(KEY, variant(&Value::String("12h".into())))], &[]),
        );
        let (value, source) = user_format(&mut Desktop::load(&cx).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(value, None);
        assert_eq!(source.path.as_deref(), Some(DB));

        tree.file(RESOURCE, "# clock override\ni3xrocks.date.format2: %H.%M\n");
        let (value, source) = user_format(&mut Desktop::load(&cx).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(value.as_deref(), Some("%H.%M"));
        assert_eq!(source.path.as_deref(), Some(RESOURCE));
        assert_eq!(source.line, Some(2));
    }
}
