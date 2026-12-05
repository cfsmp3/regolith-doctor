//! The `live` area: the normalised view of the running session, as `live`
//! prints it, from both sides' probe answers.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::Session;
use doctor_core::probe::view::{self, Output};
use doctor_core::probe::{
    Probes, SYSTEMD_ENVIRONMENT, SYSTEMD_UNITS, Status, WM_BAR_IDS, WM_BARS, WM_OUTPUTS, WM_VERSION,
};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::change::{Change, CompareArea, Skipped};

/// The members of an output a `changed` output reports.
const OUTPUT_MEMBERS: [&str; 6] = ["active", "primary", "rect", "make", "model", "serial"];
/// The members of a bar a `changed` bar reports.
const BAR_MEMBERS: [&str; 4] = ["mode", "position", "tray_outputs", "status_command"];
/// The members of a unit a `changed` unit reports.
const UNIT_MEMBERS: [&str; 3] = ["active_state", "sub_state", "result"];

/// What the live area found.
#[derive(Debug, Default)]
pub struct Comparison {
    /// The changes.
    pub changes: Vec<Change>,
    /// The probes whose items are unknown.
    pub skipped: Vec<Skipped>,
}

/// One side's view: each item list is `None` when unknown.
struct View {
    session: Option<Session>,
    version: Option<Option<String>>,
    outputs: Option<BTreeMap<String, Value>>,
    bars: Option<BTreeMap<String, Value>>,
    resources: Option<BTreeMap<String, String>>,
    units: Option<BTreeMap<String, Value>>,
    environment: Option<BTreeMap<String, String>>,
}

fn to_value<T: Serialize>(item: &T) -> Value {
    serde_json::to_value(item).unwrap_or(Value::Null)
}

/// Items by name, the first of a name counting.
fn by_name<T: Serialize>(items: Vec<T>, name: impl Fn(&T) -> String) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    for item in items {
        map.entry(name(&item)).or_insert_with(|| to_value(&item));
    }
    map
}

fn read(probes: &Probes) -> View {
    let session = probes.session();
    // A side without a window manager session has no window manager
    // answers; its resources are read as i3 reads them.
    let wm = session.unwrap_or(Session::I3);
    let units = view::units(probes).map(|units| {
        let mut map = BTreeMap::new();
        for unit in units {
            let members = json!({
                "active_state": unit.active_state,
                "sub_state": unit.sub_state,
                "result": unit.result,
            });
            map.entry(unit.unit).or_insert(members);
        }
        map
    });
    let environment = probes
        .data(SYSTEMD_ENVIRONMENT)
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| s.split_once('='))
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect()
        });
    View {
        session,
        version: view::version(probes).map(|v| v.human_readable),
        outputs: view::outputs(probes, wm).map(|o| by_name(o, |o: &Output| o.name.clone())),
        bars: view::bars(probes, wm).map(|b| by_name(b, |b| b.id.clone())),
        resources: view::resources(probes, wm).map(|db| db.0.into_iter().collect()),
        units,
        environment,
    }
}

/// The probes one side's view rests on.
fn probes_read(probes: &Probes) -> [&'static str; 7] {
    let wm = probes.session().unwrap_or(Session::I3);
    [
        WM_VERSION,
        WM_OUTPUTS,
        WM_BAR_IDS,
        WM_BARS,
        view::resources_probe(wm),
        SYSTEMD_UNITS,
        SYSTEMD_ENVIRONMENT,
    ]
}

/// The members of two objects that differ, as two objects.
fn members(a: &Value, b: &Value, names: &[&str]) -> Option<(Value, Value)> {
    let (mut x, mut y) = (Map::new(), Map::new());
    for name in names {
        let (p, q) = (&a[*name], &b[*name]);
        if p != q {
            x.insert((*name).into(), p.clone());
            y.insert((*name).into(), q.clone());
        }
    }
    (!x.is_empty()).then_some((Value::Object(x), Value::Object(y)))
}

/// Items present on one side are `added` or `removed`; items on both are
/// compared by `same` and reported as `changing`.
fn items<T: Clone + PartialEq + Into<Value>>(
    changes: &mut Vec<Change>,
    prefix: &str,
    a: Option<&BTreeMap<String, T>>,
    b: Option<&BTreeMap<String, T>>,
    changing: impl Fn(&T, &T) -> Option<(&'static str, Value, Value)>,
) {
    let (Some(a), Some(b)) = (a, b) else {
        return;
    };
    let names: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for name in names {
        let key = format!("{prefix}.{name}");
        let change = match (a.get(name), b.get(name)) {
            (Some(x), None) => Some(("removed", x.clone().into(), Value::Null)),
            (None, Some(y)) => Some(("added", Value::Null, y.clone().into())),
            (Some(x), Some(y)) => changing(x, y),
            (None, None) => None,
        };
        if let Some((kind, before, after)) = change {
            changes.push(Change::new(CompareArea::Live, kind, key, before, after));
        }
    }
}

fn changed(
    names: &'static [&'static str],
) -> impl Fn(&Value, &Value) -> Option<(&'static str, Value, Value)> {
    move |x, y| members(x, y, names).map(|(a, b)| ("changed", a, b))
}

fn value(x: &String, y: &String) -> Option<(&'static str, Value, Value)> {
    (x != y).then(|| ("value", json!(x), json!(y)))
}

/// Compares both sides' probe answers. Items whose probe did not answer
/// `ok` on at least one side are unknown and make no change.
pub fn diff(before: &Probes, after: &Probes) -> Comparison {
    let (a, b) = (read(before), read(after));
    let mut out = Comparison::default();
    let same_wm = a.session == b.session;
    let mut wanted: BTreeSet<&'static str> = BTreeSet::new();
    for probes in [before, after] {
        wanted.extend(
            probes_read(probes)
                .into_iter()
                .filter(|p| same_wm || *p != WM_VERSION),
        );
    }
    for probe in wanted {
        let answered = |p: &Probes| p.answer(probe).status == Status::Ok;
        let read_by = |p: &Probes| probes_read(p).contains(&probe);
        if (read_by(before) && !answered(before)) || (read_by(after) && !answered(after)) {
            out.skipped.push(Skipped {
                area: Some(CompareArea::Live),
                check: None,
                probe: Some(probe.to_owned()),
                reason: "probe-not-ok".into(),
            });
        }
    }
    let changes = &mut out.changes;
    if !same_wm {
        let name = |s: Option<Session>| s.map_or(Value::Null, |s| json!(s));
        changes.push(Change::new(
            CompareArea::Live,
            "value",
            "wm.session",
            name(a.session),
            name(b.session),
        ));
    } else if let (Some(x), Some(y)) = (&a.version, &b.version) {
        if x != y {
            changes.push(Change::new(
                CompareArea::Live,
                "value",
                "wm.version",
                json!(x),
                json!(y),
            ));
        }
    }
    items(
        changes,
        "output",
        a.outputs.as_ref(),
        b.outputs.as_ref(),
        changed(&OUTPUT_MEMBERS),
    );
    items(
        changes,
        "bar",
        a.bars.as_ref(),
        b.bars.as_ref(),
        changed(&BAR_MEMBERS),
    );
    items(
        changes,
        "resource",
        a.resources.as_ref(),
        b.resources.as_ref(),
        value,
    );
    let (units_a, units_b) = (a.units.as_ref(), b.units.as_ref());
    if let (Some(x), Some(y)) = (units_a, units_b) {
        for (name, p) in x {
            if let Some((before, after)) = y.get(name).and_then(|q| members(p, q, &UNIT_MEMBERS)) {
                changes.push(Change::new(
                    CompareArea::Live,
                    "changed",
                    format!("unit.{name}"),
                    before,
                    after,
                ));
            }
        }
    }
    items(
        changes,
        "environment",
        a.environment.as_ref(),
        b.environment.as_ref(),
        value,
    );
    out
}
