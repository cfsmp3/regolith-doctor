//! DISP-006: a monitor layout that leaves part of the X screen dark, puts
//! outputs on top of each other, or leaves an output the pointer cannot
//! reach.

use doctor_core::fix::Proposal;
use doctor_core::probe::view::{self, Output, Rect};
use doctor_core::probe::{WM_OUTPUTS, X11_SCREEN};
use doctor_core::{CheckError, Finding, Session, Severity};

use super::{Live, MonitorLayout, probe};

/// A rectangle as `WxH+X+Y`.
fn geometry(r: &Rect) -> String {
    format!("{}x{}{:+}{:+}", r.width, r.height, r.x, r.y)
}

/// The edges of a rectangle: left, top, right, bottom.
fn edges(r: &Rect) -> (i64, i64, i64, i64) {
    (r.x, r.y, r.x + r.width, r.y + r.height)
}

/// The intersection of two rectangles, when it has an area.
fn intersection(a: &Rect, b: &Rect) -> Option<Rect> {
    let (al, at, ar, ab) = edges(a);
    let (bl, bt, br, bb) = edges(b);
    let (l, t, r, b) = (al.max(bl), at.max(bt), ar.min(br), ab.min(bb));
    (l < r && t < b).then_some(Rect {
        x: l,
        y: t,
        width: r - l,
        height: b - t,
    })
}

/// Whether `outer` holds all of `inner`.
fn contains(outer: &Rect, inner: &Rect) -> bool {
    let (ol, ot, or, ob) = edges(outer);
    let (il, it, ir, ib) = edges(inner);
    ol <= il && ot <= it && ir <= or && ib <= ob
}

/// Whether two rectangles share a piece of border of positive length.
fn share_border(a: &Rect, b: &Rect) -> bool {
    let (al, at, ar, ab) = edges(a);
    let (bl, bt, br, bb) = edges(b);
    let side_by_side = (ar == bl || br == al) && at.max(bt) < ab.min(bb);
    let stacked = (ab == bt || bb == at) && al.max(bl) < ar.min(br);
    side_by_side || stacked
}

/// The parts of the screen `0,0,width,height` outside `bounds`: the strip
/// above and the strip below span the screen's width; the strips to the
/// left and to the right span what lies between them. In that order:
/// top, left, right, bottom.
fn uncovered(width: i64, height: i64, bounds: &Rect) -> Vec<Rect> {
    let (l, t, r, b) = edges(bounds);
    let (l, t) = (l.clamp(0, width), t.clamp(0, height));
    let (r, b) = (r.clamp(l, width), b.clamp(t, height));
    let strip = |x: i64, y: i64, w: i64, h: i64| {
        (w > 0 && h > 0).then_some(Rect {
            x,
            y,
            width: w,
            height: h,
        })
    };
    [
        strip(0, 0, width, t),
        strip(0, t, l, b - t),
        strip(r, t, width - r, b - t),
        strip(0, b, width, height - b),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The smallest rectangle around all of `rects`.
fn bounding_box(rects: &[Rect]) -> Option<Rect> {
    let (mut l, mut t, mut r, mut b) = edges(rects.first()?);
    for rect in &rects[1..] {
        let (rl, rt, rr, rb) = edges(rect);
        (l, t, r, b) = (l.min(rl), t.min(rt), r.max(rr), b.max(rb));
    }
    Some(Rect {
        x: l,
        y: t,
        width: r - l,
        height: b - t,
    })
}

/// The fix text every finding carries.
fn report_only(finding: Finding) -> Proposal {
    Proposal::manual(finding.with_fix(
        MonitorLayout::FIX_CLASS,
        "Arrange the monitors so that they cover the screen, do not overlap and touch each other along an edge (display settings, xrandr or the output configuration). Report-only: nothing is changed.",
    ))
}

/// The dark area (i3 only): the X screen past the monitors' bounding box.
fn dark_area(live: &Live<'_>) -> Option<Proposal> {
    if live.session != Session::I3 {
        return None;
    }
    let screen = view::screen(live.probes)?;
    let rects: Vec<Rect> = screen
        .monitors
        .as_ref()?
        .iter()
        .map(|m| Rect {
            x: m.x,
            y: m.y,
            width: m.width,
            height: m.height,
        })
        .collect();
    let bounds = bounding_box(&rects)?;
    let strips = uncovered(screen.width, screen.height, &bounds);
    if strips.is_empty() {
        return None;
    }
    let names: Vec<String> = strips.iter().map(geometry).collect();
    let message = format!(
        "the X screen is {}x{} but its monitors cover only {}; {} of the screen shows on no monitor and stays dark and out of the pointer's reach",
        screen.width,
        screen.height,
        geometry(&bounds),
        names.join(", ")
    );
    let note = format!(
        "screen {}x{}; monitors: {}",
        screen.width,
        screen.height,
        screen
            .monitors
            .iter()
            .flatten()
            .zip(&rects)
            .map(|(m, r)| format!("{} {}", m.name, geometry(r)))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Some(report_only(
        live.finding(MonitorLayout::ID, Severity::Warning, message)
            .with_evidence(probe(X11_SCREEN, note)),
    ))
}

/// The outputs that are shown: active, with a size, and not i3's
/// whole-screen pseudo-output.
fn shown(outputs: &[Output]) -> Vec<&Output> {
    outputs
        .iter()
        .filter(|o| o.active && !o.is_xroot() && o.rect.width > 0 && o.rect.height > 0)
        .collect()
}

/// The active outputs for the evidence.
fn outputs_note(outputs: &[&Output]) -> String {
    let each: Vec<String> = outputs
        .iter()
        .map(|o| format!("{} {}", o.name, geometry(&o.rect)))
        .collect();
    format!("active outputs: {}", each.join(", "))
}

/// Overlapping pairs: rectangles that intersect with an area, unless they
/// are equal or one holds the other (mirroring).
fn overlaps(live: &Live<'_>, outputs: &[&Output]) -> Vec<Proposal> {
    let mut proposals = Vec::new();
    for (i, a) in outputs.iter().enumerate() {
        for b in &outputs[i + 1..] {
            let Some(shared) = intersection(&a.rect, &b.rect) else {
                continue;
            };
            if contains(&a.rect, &b.rect) || contains(&b.rect, &a.rect) {
                continue;
            }
            let message = format!(
                "outputs {} ({}) and {} ({}) overlap in {}: windows and clicks there belong to one of them while the other shows them too",
                a.name,
                geometry(&a.rect),
                b.name,
                geometry(&b.rect),
                geometry(&shared)
            );
            proposals.push(report_only(
                live.finding(MonitorLayout::ID, Severity::Warning, message)
                    .with_evidence(probe(WM_OUTPUTS, outputs_note(outputs))),
            ));
        }
    }
    proposals
}

/// The groups of outputs the pointer can move between: outputs that
/// overlap or share a piece of border are linked. Each group in the
/// outputs' order, the groups by their first output.
fn groups<'o>(outputs: &[&'o Output]) -> Vec<Vec<&'o Output>> {
    let mut group: Vec<usize> = (0..outputs.len()).collect();
    // Join until nothing changes: each output takes the lowest group of
    // any output it is linked to.
    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..outputs.len() {
            for j in 0..outputs.len() {
                let (a, b) = (&outputs[i].rect, &outputs[j].rect);
                let linked = intersection(a, b).is_some() || share_border(a, b);
                if linked && group[j] < group[i] {
                    group[i] = group[j];
                    changed = true;
                }
            }
        }
    }
    let mut out: Vec<(usize, Vec<&Output>)> = Vec::new();
    for (output, id) in outputs.iter().zip(&group) {
        match out.iter_mut().find(|(g, _)| g == id) {
            Some((_, members)) => members.push(output),
            None => out.push((*id, vec![output])),
        }
    }
    out.into_iter().map(|(_, members)| members).collect()
}

/// Outputs the pointer cannot reach: more than one group.
fn unreachable(live: &Live<'_>, outputs: &[&Output]) -> Option<Proposal> {
    if outputs.len() < 2 {
        return None;
    }
    let groups = groups(outputs);
    if groups.len() < 2 {
        return None;
    }
    let listed: Vec<String> = groups
        .iter()
        .map(|g| {
            let names: Vec<&str> = g.iter().map(|o| o.name.as_str()).collect();
            format!("[{}]", names.join(", "))
        })
        .collect();
    let message = format!(
        "the outputs fall into {} groups that share no edge, so the pointer cannot move from one group to another: {}",
        groups.len(),
        listed.join(", ")
    );
    Some(report_only(
        live.finding(MonitorLayout::ID, Severity::Warning, message)
            .with_evidence(probe(WM_OUTPUTS, outputs_note(outputs))),
    ))
}

pub(crate) fn layout(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut proposals: Vec<Proposal> = dark_area(live).into_iter().collect();
    if let Some(outputs) = view::outputs(live.probes, live.session) {
        let outputs = shown(&outputs);
        proposals.extend(overlaps(live, &outputs));
        proposals.extend(unreachable(live, &outputs));
    }
    Ok(proposals)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(width: i64, height: i64, x: i64, y: i64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn strips_outside_the_bounding_box() {
        let strips =
            |w, h, b: Rect| -> Vec<String> { uncovered(w, h, &b).iter().map(geometry).collect() };
        assert_eq!(
            strips(3840, 2160, rect(3840, 1080, 0, 0)),
            ["3840x1080+0+1080"]
        );
        assert!(strips(4480, 1440, rect(4480, 1440, 0, 0)).is_empty());
        assert_eq!(
            strips(4000, 2200, rect(3000, 2000, 500, 100)),
            [
                "4000x100+0+0",
                "500x2000+0+100",
                "500x2000+3500+100",
                "4000x100+0+2100"
            ]
        );
        // Monitors reaching past the screen leave nothing uncovered there.
        assert!(strips(1920, 1080, rect(3840, 1080, 0, 0)).is_empty());
    }

    #[test]
    fn overlaps_mirrors_borders_and_corners() {
        let a = rect(1920, 1080, 0, 0);
        assert_eq!(
            intersection(&a, &rect(1920, 1080, 1000, 0)).map(|r| geometry(&r)),
            Some("920x1080+1000+0".to_owned())
        );
        assert!(contains(&a, &rect(1280, 720, 0, 0)));
        assert!(contains(&a, &a));
        assert!(intersection(&a, &rect(1920, 1080, 1920, 0)).is_none());
        assert!(share_border(&a, &rect(1920, 1080, 1920, 1079)));
        assert!(!share_border(&a, &rect(1920, 1080, 1920, 1080)));
        assert!(share_border(&a, &rect(10, 10, 0, -10)));
        assert!(!share_border(&a, &rect(1920, 1080, 2500, 0)));
    }

    #[test]
    fn groups_keep_the_outputs_order() {
        let output = |name: &str, r: Rect| Output {
            name: name.to_owned(),
            active: true,
            rect: r,
            ..Output::default()
        };
        let outputs = [
            output("A", rect(100, 100, 0, 0)),
            output("B", rect(100, 100, 500, 0)),
            output("C", rect(100, 100, 100, 50)),
            output("D", rect(100, 100, 400, 0)),
        ];
        let refs: Vec<&Output> = outputs.iter().collect();
        let names: Vec<Vec<&str>> = groups(&refs)
            .iter()
            .map(|g| g.iter().map(|o| o.name.as_str()).collect())
            .collect();
        assert_eq!(names, [vec!["A", "C"], vec!["B", "D"]]);
    }
}
