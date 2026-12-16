//! CFG-017: a `set_from_resource` default the user edited that never
//! applies.
//!
//! A `set_from_resource` line's default is used only while nothing
//! supplies the resource. With a look loaded, almost every key Regolith
//! reads is supplied, so editing the default in a copied partial or root
//! configuration (a gap size, the bar position, a workspace name) changes
//! nothing: the resolver's value wins. The check reports a user line whose
//! default differs from the value in effect and from the stock default of
//! the key (so an unchanged copy of a stock line stays silent), and says
//! which Xresources line would put the default in force. Lines CFG-007
//! reports (a Regolith 2 key) are left to it; CFG-012's first rule is
//! silent for the lines reported here.

use std::collections::{HashMap, HashSet};

use doctor_core::fix::Proposal;
use doctor_core::wm::lines::strip_quotes;
use doctor_core::wm::{Config, Role, VarKind, Wm};
use doctor_core::xres::session::{Resolved, resolve};
use doctor_core::{Context, Evidence, Finding, FixClass, Session, Severity};

use super::{EditedDefault, Facts, is_home, names, session_name};

/// One line CFG-017 reports.
struct Overridden {
    session: Session,
    /// The variable, as an index into the configuration's variables.
    variable: usize,
}

/// The defaults the stock configuration of a session declares for each
/// key: the shipped files it loads, and the stock root configuration,
/// which counts even when a user root configuration replaces it.
fn stock_defaults(cx: &Context, facts: &Facts, config: &Config) -> HashMap<String, Vec<String>> {
    let mut stock: HashMap<String, Vec<String>> = HashMap::new();
    let mut add = |c: &Config, role: Role| {
        for var in &c.variables {
            let (Some(resource), Some(default)) = (&var.resource, &var.default) else {
                continue;
            };
            if var.kind == VarKind::SetFromResource && c.files[var.file].kind == role {
                stock
                    .entry(resource.key.clone())
                    .or_default()
                    .push(default.clone());
            }
        }
    };
    add(config, Role::Shipped);
    if config.root.as_ref().is_some_and(|r| r.user) {
        let path = format!("/etc/regolith/{}/config", Wm::of(config.session).name());
        let stock_config = facts.world.config_from(&cx.fs, config.session, &path);
        add(&stock_config, Role::Root);
    } else {
        add(config, Role::Root);
    }
    stock
}

/// The lines CFG-017 reports, in reading order per session.
fn overridden(cx: &Context, facts: &Facts) -> Vec<Overridden> {
    let cfg007: HashSet<(Session, String, u32)> = names::undefined(cx, facts)
        .into_iter()
        .flat_map(|p| {
            let sessions = p.finding.sessions.clone();
            let place = p
                .finding
                .evidence
                .first()
                .and_then(|e| Some((e.path.clone()?, e.line?)));
            sessions
                .into_iter()
                .filter_map(move |s| place.clone().map(|(path, line)| (s, path, line)))
        })
        .collect();
    let mut out = Vec::new();
    for config in &facts.configs {
        let stock = stock_defaults(cx, facts, config);
        for (index, var) in config.variables.iter().enumerate() {
            let (Some(resource), Some(default)) = (&var.resource, &var.default) else {
                continue;
            };
            let file = &config.files[var.file];
            if var.kind != VarKind::SetFromResource
                || !is_home(config, file)
                || resource.uses_default
                || *default == var.value
                || stock
                    .get(&resource.key)
                    .is_some_and(|d| d.contains(default))
                || cfg007.contains(&(config.session, var.origin.path.clone(), var.origin.line))
            {
                continue;
            }
            out.push(Overridden {
                session: config.session,
                variable: index,
            });
        }
    }
    out
}

/// The lines CFG-017 reports, as (session, path, line): CFG-012's first
/// rule leaves them to it.
pub(super) fn overridden_lines(cx: &Context, facts: &Facts) -> HashSet<(Session, String, u32)> {
    overridden(cx, facts)
        .into_iter()
        .filter_map(|o| {
            let var = &facts.config(o.session)?.variables[o.variable];
            Some((o.session, var.origin.path.clone(), var.origin.line))
        })
        .collect()
}

pub(super) fn edited_defaults(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    let mut resolved: HashMap<Session, Resolved> = HashMap::new();
    for item in overridden(cx, facts) {
        let Some(config) = facts.config(item.session) else {
            continue;
        };
        let var = &config.variables[item.variable];
        let (Some(resource), Some(default)) = (&var.resource, &var.default) else {
            continue;
        };
        let key = &resource.key;
        let resolved = resolved
            .entry(config.session)
            .or_insert_with(|| resolve(&cx.fs, facts.world.home(), config.session));
        let Some(entry) = resolved.lookup(key.as_bytes()) else {
            continue;
        };
        let definition = &entry.definition;
        let wanted = strip_quotes(default.trim());
        let user_file = facts.world.home().map(|h| h.user_file());
        let line = format!("{key}: {wanted}");
        let advice = if user_file.as_deref() == Some(definition.path.as_str()) {
            format!(
                "change the line there to `{line}` to put the default in force, or drop the edited default"
            )
        } else {
            format!(
                "to put it in force, add `{line}` to ~/.config/regolith3/Xresources instead of editing the default"
            )
        };
        let here = format!("{}:{}", var.origin.path, var.origin.line);
        findings.push(
            Finding::new(
                EditedDefault::ID,
                Severity::Warning,
                format!(
                    "{here} gives {key} the default `{default}`, but the {} session takes `{}` from {}:{}, so the edited default never applies; {advice}",
                    session_name(config.session),
                    var.value,
                    definition.path,
                    definition.line
                ),
            )
            .with_sessions(&[config.session])
            .with_evidence(Evidence::file(var.origin.path.clone()).at_line(var.origin.line))
            .with_evidence(
                Evidence::file(definition.path.clone())
                    .at_line(definition.line)
                    .with_note(format!(
                        "{key}: {}",
                        String::from_utf8_lossy(&definition.value)
                    )),
            )
            .with_fix(
                FixClass::ReportOnly,
                format!(
                    "Put `{line}` into ~/.config/regolith3/Xresources (replacing any line there that sets {key}); a set_from_resource default applies only while nothing sets the resource."
                ),
            ),
        );
    }
    findings.into_iter().map(Proposal::manual).collect()
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, RootFs};

    use super::super::{EditedDefault, OneSession};
    use super::*;

    const HOME: &str = "/home/user";
    const UC: &str = "/home/user/.config/regolith3/common-wm/config.d";
    const XR: &str = "/home/user/.config/regolith3/Xresources";

    /// Both sessions; a shipped partial declares the gap with the default 5
    /// and the bar mode with `dock`; a look-like resource file (the user's,
    /// here) sets the gap.
    fn tree() -> TempTree {
        let t = TempTree::new();
        let status: String = ["regolith-session-flashback", "regolith-session-sway"]
            .iter()
            .map(|p| {
                format!(
                    "Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
                )
            })
            .collect();
        t.file("/var/lib/dpkg/status", status);
        for wm in ["i3", "sway"] {
            t.file(
                &format!("/etc/regolith/{wm}/config"),
                format!(
                    "set_from_resource $ws1 wm.workspace.01.name \"1\"\ninclude /usr/share/regolith/common/config.d/*\ninclude ~/.config/regolith3/common-wm/config.d/*\ninclude ~/.config/regolith3/{wm}/config.d/*\n"
                ),
            );
        }
        t.file(
            "/usr/share/regolith/common/config.d/35_gaps",
            "set_from_resource $gap wm.gaps.inner.size 5\nset_from_resource $barmode wm.bar.mode dock\n",
        )
        .file(XR, "wm.gaps.inner.size: 7\nwm.workspace.01.name: 1: one\n");
        t
    }

    fn found(check: &dyn Check, t: &TempTree) -> Vec<Finding> {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some(HOME.into());
        check.run(&cx).unwrap()
    }

    /// A file and line of evidence.
    type Place = (String, Option<u32>);

    fn places(found: &[Finding]) -> Vec<(Vec<Session>, Vec<Place>)> {
        found
            .iter()
            .map(|f| {
                (
                    f.sessions.clone(),
                    f.evidence
                        .iter()
                        .map(|e| (e.path.clone().unwrap_or_default(), e.line))
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn an_edited_default_the_resources_override_is_reported_once_per_session() {
        let t = tree();
        t.file(
            &format!("{UC}/36_gaps"),
            "set_from_resource $gap wm.gaps.inner.size 20\n",
        );
        let edited = found(&EditedDefault, &t);
        let line = |l| (format!("{UC}/36_gaps"), Some(l));
        let xr = |l| (XR.to_owned(), Some(l));
        assert_eq!(
            places(&edited),
            [
                (vec![Session::I3], vec![line(1), xr(1)]),
                (vec![Session::Sway], vec![line(1), xr(1)]),
            ]
        );
        assert!(edited[0].message.contains("`wm.gaps.inner.size: 20`"));
        assert!(edited[0].message.contains("`7`"));
        assert_eq!(edited[0].severity, Severity::Warning);
        // CFG-012's first rule leaves the line to CFG-017.
        assert!(found(&OneSession, &t).is_empty());
    }

    #[test]
    fn a_default_overridden_by_the_look_suggests_adding_a_user_value() {
        let t = tree();
        let look = "/usr/share/regolith-look/default/root";
        t.file(XR, "regolith.look.path: /usr/share/regolith-look/default\n")
            .file(look, "wm.gaps.inner.size: 7\n")
            .file(
                &format!("{UC}/36_gaps"),
                "set_from_resource $gap wm.gaps.inner.size 20\n",
            );
        let edited = found(&EditedDefault, &t);
        assert_eq!(edited.len(), 2);
        for finding in edited {
            assert_eq!(finding.evidence[1].path.as_deref(), Some(look));
            assert!(finding.message.contains("add `wm.gaps.inner.size: 20`"));
        }
    }

    #[test]
    fn stock_defaults_used_defaults_and_old_keys_are_not_reported() {
        // The stock default, and a default equal to the value in effect.
        let t = tree();
        t.file(
            &format!("{UC}/36_gaps"),
            "set_from_resource $gap wm.gaps.inner.size 5\nset_from_resource $gap2 wm.gaps.inner.size 7\n",
        );
        assert!(found(&EditedDefault, &t).is_empty());
        // A default the session uses (nothing sets wm.bar.mode): CFG-012's.
        let t = tree();
        t.file(
            &format!("{UC}/70_bar"),
            "set_from_resource $barmode wm.bar.mode hide\n",
        );
        assert!(found(&EditedDefault, &t).is_empty());
        assert_eq!(found(&OneSession, &t).len(), 2);
        // A Regolith 2 key is CFG-007's.
        let t = tree();
        t.file(
            &format!("{UC}/36_gaps"),
            "set_from_resource $i3-wm.gap i3-wm.gaps.inner.size 20\n",
        );
        assert!(found(&EditedDefault, &t).is_empty());
    }

    #[test]
    fn a_copied_root_configuration_counts_the_stock_root_defaults() {
        let t = tree();
        let stock = std::fs::read_to_string(t.path("/etc/regolith/i3/config")).unwrap();
        // An unchanged copy says nothing; an edited default does.
        t.file("/home/user/.config/regolith3/i3/config", &stock);
        assert!(found(&EditedDefault, &t).is_empty());
        t.file(
            "/home/user/.config/regolith3/i3/config",
            stock.replace("\"1\"", "\"1: Term\""),
        );
        let edited = found(&EditedDefault, &t);
        assert_eq!(
            places(&edited),
            [(
                vec![Session::I3],
                vec![
                    ("/home/user/.config/regolith3/i3/config".to_owned(), Some(1)),
                    (XR.to_owned(), Some(2))
                ]
            )]
        );
        assert!(
            edited[0]
                .message
                .contains("`wm.workspace.01.name: 1: Term`")
        );
    }
}
