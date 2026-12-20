//! `upgrade-check`: what an Ubuntu release upgrade would do to Regolith,
//! foretold from the files under the root and the target's package lists.

use std::path::Path;

use doctor_checks::upgrade::{self, Forecast, Request};
use doctor_core::{Context, ExitStatus, RootFs};

use crate::cli::Global;
use crate::{Failure, print_json};

/// Runs the command. `--snapshot` (status 3) is refused first, then
/// `--user` (status 4), and only then are the inputs looked at, `--to`
/// among them, so `--to` is checked here rather than by the parser.
pub(crate) fn upgrade_check(
    global: &Global,
    to: Option<&str>,
    lists: Option<&Path>,
) -> Result<ExitStatus, Failure> {
    if global.snapshot.is_some() {
        return Err(Failure::Error(
            "upgrade-check asks no session, so it takes no --snapshot".into(),
        ));
    }
    if global.user.is_some() {
        return Err(Failure::NotImplemented("--user".into()));
    }
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let to = to.ok_or_else(|| Failure::Error("upgrade-check requires --to CODENAME".into()))?;
    let mut cx = Context::new(fs);
    cx.home = crate::home(global);
    let forecast = upgrade::forecast(&cx, &Request { to, lists })
        .map_err(|e| Failure::Error(e.to_string()))?;
    if global.json {
        print_json(&forecast)?;
    } else {
        print_text(&forecast);
    }
    Ok(forecast.exit_status())
}

fn print_text(forecast: &Forecast) {
    for verdict in &forecast.findings {
        println!(
            "{} {} [{}]: {}",
            verdict.severity,
            verdict.kind,
            verdict.package.as_deref().unwrap_or_default(),
            verdict.message
        );
    }
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    let summary = &forecast.summary;
    println!(
        "{} -> {}: {}, {}, {} info{}",
        forecast.from.codename,
        forecast.to.codename,
        plural(summary.error, "error"),
        plural(summary.warning, "warning"),
        summary.info,
        if forecast.lists.is_none() {
            " (packages not judged: no --lists)"
        } else {
            ""
        }
    );
}
