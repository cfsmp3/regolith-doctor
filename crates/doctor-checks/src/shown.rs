//! Findings and proposals as compact text, so that the checks' tests can
//! compare a whole finding at once: severity, message, every piece of
//! evidence, the fix text and the repair.

use doctor_core::Finding;
use doctor_core::fix::Proposal;

/// One finding: `<severity> <message>`, then one line per piece of
/// evidence (`at <path>:<line> <note> [<package>]`) and one per fix.
pub(crate) fn finding(f: &Finding) -> String {
    let mut out = format!("{:?} {}", f.severity, f.message);
    for e in &f.evidence {
        out.push_str("\n  at ");
        out.push_str(e.path.as_deref().unwrap_or("-"));
        if let Some(line) = e.line {
            out.push_str(&format!(":{line}"));
        }
        if let Some(note) = &e.note {
            out.push_str(&format!(" {note}"));
        }
        if let Some(package) = &e.package {
            out.push_str(&format!(" [{package}]"));
        }
    }
    for fix in &f.fixes {
        out.push_str(&format!("\n  fix {:?}: {}", fix.class, fix.summary));
    }
    out
}

/// One proposal: its finding, then `repair <repair>`.
pub(crate) fn proposal(p: &Proposal) -> String {
    format!("{}\n  repair {:?}", finding(&p.finding), p.repair)
}

/// Every proposal, each as [`proposal`] gives it.
pub(crate) fn proposals(ps: &[Proposal]) -> Vec<String> {
    ps.iter().map(proposal).collect()
}
