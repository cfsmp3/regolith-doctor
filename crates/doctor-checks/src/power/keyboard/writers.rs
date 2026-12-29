//! Static identification of commands that change an LED.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::dpkg::filter::fnmatch;
use doctor_core::fix::{Proposal, Repair};
use doctor_core::session::{env::Scope, join};
use doctor_core::wm::{self, Origin};
use doctor_core::{CheckError, Evidence, FsError, Session, Severity};

use crate::session::input_methods::marker;

use super::super::brightness::commands::{
    Invocation, binding_execs, brightnessctl_args, invocations, light_led,
};
use super::super::brightness::{
    devices::{Led, writable},
    light_is_setuid_root,
};
use super::super::idle;
use super::super::swayidle::{self, Keyword, Outcome};
use super::super::{Facts, Judged, KeyboardLightWriters, Regime, SESSIONS, Sway, units};
use super::service::{i3_power, sway_power};
use super::{Backlights, effective_bindings, report};

#[derive(Clone, Copy)]
enum Tool {
    Brightnessctl,
    Light,
    Shell,
}

struct Target<'a> {
    tool: Tool,
    name: &'a str,
}

fn brightness_path(path: &str) -> Option<&str> {
    path.strip_prefix("/sys/class/leds/")?
        .strip_suffix("/brightness")
}

fn targets<'a>(tool: &str, args: &'a [String], outputs: &'a [String]) -> Vec<Target<'a>> {
    match tool {
        "brightnessctl" => brightnessctl_args(args)
            .and_then(|(backlight_only, _, _, device)| {
                (!backlight_only).then_some(device).flatten()
            })
            .map(|name| Target {
                tool: Tool::Brightnessctl,
                name,
            })
            .into_iter()
            .collect(),
        "light" => light_led(args)
            .map(|name| Target {
                tool: Tool::Light,
                name,
            })
            .into_iter()
            .collect(),
        "echo" | "printf" | "tee" => {
            let paths = outputs.iter().chain(args.iter().filter(|_| tool == "tee"));
            paths
                .filter_map(|path| {
                    brightness_path(path).map(|name| Target {
                        tool: Tool::Shell,
                        name,
                    })
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

#[derive(Default)]
pub(super) struct Effects<'a> {
    pub writes_led: bool,
    pub sudo: bool,
    pub blocked: Vec<&'a Led>,
    writable: Vec<&'a Led>,
    globs: BTreeSet<String>,
}

pub(super) struct Writers<'a> {
    facts: &'a Facts,
    logind: bool,
    privileged_light: bool,
}

impl<'a> Writers<'a> {
    pub fn read(facts: &'a Facts) -> Result<Self, CheckError> {
        Ok(Self {
            facts,
            logind: marker(
                &facts.fs,
                "/usr/bin/brightnessctl",
                b"org.freedesktop.login1",
            )? == Some(true),
            privileged_light: light_is_setuid_root(facts)?,
        })
    }

    fn can_write(&self, tool: Tool, led: &Led, root_exec: bool) -> Result<Option<bool>, FsError> {
        if matches!(tool, Tool::Brightnessctl) && self.logind
            || matches!(tool, Tool::Light) && self.privileged_light
        {
            return Ok(Some(true));
        }
        self.facts
            .account
            .as_ref()
            .map(|account| {
                if root_exec && account.uid == 0 {
                    Ok(true)
                } else {
                    writable(&self.facts.fs, account, [led.path.as_str()])
                }
            })
            .transpose()
    }

    pub fn inspect<'led>(
        &self,
        calls: &[Invocation],
        leds: &[&'led Led],
        root_exec: bool,
    ) -> Result<Effects<'led>, FsError> {
        let mut result = Effects::default();
        self.inspect_calls(calls, leds, root_exec, 0, &mut result)?;
        result.blocked.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        result.blocked.dedup_by(|a, b| a.name == b.name);
        result.writable.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        result.writable.dedup_by(|a, b| a.name == b.name);
        Ok(result)
    }

    fn inspect_calls<'led>(
        &self,
        calls: &[Invocation],
        leds: &[&'led Led],
        root_exec: bool,
        depth: u8,
        result: &mut Effects<'led>,
    ) -> Result<(), FsError> {
        if depth == 8 {
            return Ok(());
        }
        for call in calls {
            let Some((program, args)) = call.words.split_first() else {
                continue;
            };
            let program = wm::base_name(program);
            if matches!(program, "sh" | "bash" | "dash" | "zsh" | "ksh") {
                if let Some(pair) = args.windows(2).find(|pair| pair[0] == "-c") {
                    self.inspect_calls(&invocations(&pair[1]), leds, root_exec, depth + 1, result)?;
                    continue;
                }
            }
            if program == "sudo" {
                result.sudo = true;
                for (at, program) in args.iter().enumerate() {
                    for target in targets(wm::base_name(program), &args[at + 1..], &call.outputs) {
                        result.blocked.extend(matching(&target, leds));
                    }
                }
                continue;
            }
            for target in targets(program, args, &call.outputs) {
                let mut blocked = Vec::new();
                let mut allowed = Vec::new();
                for led in matching(&target, leds) {
                    result.writes_led = true;
                    match self.can_write(target.tool, led, root_exec)? {
                        Some(true) => allowed.push(led),
                        Some(false) => blocked.push(led),
                        None => (),
                    }
                }
                if allowed.is_empty() {
                    result.blocked.extend(blocked);
                } else {
                    result.writable.extend(allowed);
                    if is_glob(&target) {
                        result.globs.insert(target.name.to_owned());
                    }
                }
            }
        }
        Ok(())
    }
}

fn is_glob(target: &Target<'_>) -> bool {
    matches!(target.tool, Tool::Brightnessctl) && target.name.contains(['*', '?'])
}

fn matching<'led>(target: &Target<'_>, leds: &[&'led Led]) -> Vec<&'led Led> {
    leds.iter()
        .copied()
        .filter(|led| {
            if is_glob(target) {
                fnmatch(target.name, &led.name)
            } else {
                target.name == led.name
            }
        })
        .collect()
}

fn locker_commands(call: &Invocation) -> Vec<Invocation> {
    let Some((program, args)) = call.words.split_first() else {
        return Vec::new();
    };
    match wm::base_name(program) {
        "xss-lock" => {
            let target = args
                .iter()
                .position(|arg| arg == "--")
                .map(|index| &args[index + 1..])
                .unwrap_or_else(|| {
                    let mut args = args;
                    while let Some((option, rest)) = args.split_first() {
                        if !option.starts_with('-') {
                            break;
                        }
                        args = rest;
                        if matches!(option.as_str(), "-n" | "--notifier" | "-s" | "--session") {
                            if let Some((_, rest)) = args.split_first() {
                                args = rest;
                            }
                        }
                    }
                    args
                });
            if target.len() == 1 {
                invocations(&target[0])
            } else {
                vec![Invocation {
                    words: target.to_vec(),
                    outputs: call.outputs.clone(),
                }]
            }
        }
        "xautolock" => args
            .windows(2)
            .filter(|pair| pair[0] == "-locker")
            .flat_map(|pair| invocations(&pair[1]))
            .collect(),
        "xidlehook" => args
            .windows(4)
            .filter(|timer| timer[0] == "--timer")
            .flat_map(|timer| timer[2..].iter().flat_map(|command| invocations(command)))
            .collect(),
        _ => Vec::new(),
    }
}

/// Swayidle's options before its first event. Retains the effective config option.
fn swayidle_args(words: &[String]) -> (Option<&str>, &[String]) {
    let mut next = words.get(1..).unwrap_or_default();
    let mut config = None;
    while let Some((word, rest)) = next.split_first() {
        if word == "--" {
            return (config, rest);
        }
        let Some(flags) = word.strip_prefix('-').filter(|flags| !flags.is_empty()) else {
            break;
        };
        next = rest;
        if let Some((at, option)) = flags
            .char_indices()
            .find(|(_, flag)| matches!(flag, 'C' | 'S'))
        {
            let attached = &flags[at + 1..];
            let value = if attached.is_empty() {
                let Some((value, rest)) = next.split_first() else {
                    break;
                };
                next = rest;
                value
            } else {
                attached
            };
            if option == 'C' {
                config = Some(value);
            }
        }
    }
    (config, next)
}

fn event_commands(mut args: &[String]) -> Vec<Invocation> {
    let mut out = Vec::new();
    while let Some((event, rest)) = args.split_first() {
        match (event.as_str(), rest) {
            ("timeout", [seconds, command, remaining @ ..]) => {
                let active = seconds.parse::<u32>().is_ok_and(|seconds| seconds > 0);
                args = remaining;
                if active {
                    out.extend(invocations(command));
                }
                match args {
                    [resume, command, remaining @ ..] if resume == "resume" => {
                        if active {
                            out.extend(invocations(command));
                        }
                        args = remaining;
                    }
                    _ => {}
                }
            }
            ("before-sleep" | "after-resume" | "lock", [command, remaining @ ..]) => {
                out.extend(invocations(command));
                args = remaining;
            }
            ("unlock" | "idlehint", [_, remaining @ ..]) => args = remaining,
            _ => return Vec::new(),
        }
    }
    out
}

type SwayEvents = Vec<(Evidence, Vec<Invocation>)>;

fn file_events(path: &str, outcome: Outcome, out: &mut SwayEvents) {
    let Outcome::Lines(lines) = outcome else {
        return;
    };
    let mut seen = Vec::new();
    for line in lines.into_iter().rev() {
        if matches!(line.keyword, Keyword::Unlock | Keyword::Idlehint) {
            continue;
        }
        if line.keyword.replaces() {
            if seen.contains(&line.keyword) {
                continue;
            }
            seen.push(line.keyword);
        }
        let calls = line
            .commands
            .iter()
            .flat_map(|command| invocations(command))
            .collect();
        out.push((Evidence::file(path).at_line(line.line), calls));
    }
}

fn extra_file(
    facts: &Facts,
    judged: &Judged,
    scope: Scope,
    path: &str,
    out: &mut SwayEvents,
) -> Result<(), FsError> {
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        let Some(home) = facts.home.as_deref() else {
            return Ok(());
        };
        join(home, path)
    };
    if !swayidle::readable(&facts.fs, &path, facts.account.as_ref())? {
        return Ok(());
    }
    if let Some(bytes) = idle::read_file(facts, &path)? {
        let vars = judged.model.env.scope(scope);
        file_events(
            &path,
            swayidle::parse(&bytes, &|name| swayidle::lookup(vars, name)),
            out,
        );
    }
    Ok(())
}

fn sway_events(
    facts: &Facts,
    judged: &Judged,
    world: &wm::World,
    state: &Sway,
) -> Result<SwayEvents, CheckError> {
    let mut out = Vec::new();
    if state.reads_default_file() {
        if let Some(file) = idle::sway_file(facts, judged)? {
            file_events(&file.path, file.outcome, &mut out);
        }
    }
    let unit_exec = match &state.regime {
        Regime::OwnFile(unit) | Regime::DefaultFile(unit) if state.swayidle() => facts
            .fs
            .read_to_string(unit)?
            .and_then(|text| units::exec_start(&text))
            .map(|exec| (unit, exec)),
        _ => None,
    };
    if let Some((unit, exec)) = unit_exec {
        let (file, args) = swayidle_args(&exec.words);
        if let Some(path) = file {
            let mut path = path.to_owned();
            if let Some(home) = facts.home.as_deref() {
                path = path.replace("%h", home);
            }
            if let Some(account) = &facts.account {
                path = path.replace("%t", &format!("/run/user/{}", account.uid));
            }
            extra_file(facts, judged, Scope::Session, &path, &mut out)?;
        }
        out.push((
            Evidence::file(unit).at_line(exec.line),
            event_commands(args),
        ));
    }
    for extra in idle::extras(facts, world, judged, &["swayidle"])? {
        let (file, args) = swayidle_args(&extra.words);
        let loaded = if let Some(path) = file {
            Some(path.to_owned())
        } else {
            idle::search(facts, judged, extra.scope)
                .map(|search| search.file(&facts.fs, facts.account.as_ref()))
                .transpose()?
                .flatten()
        };
        if let Some(path) = loaded {
            extra_file(facts, judged, extra.scope, &path, &mut out)?;
        }
        out.push((extra.evidence, event_commands(args)));
    }
    Ok(out)
}

fn evidence(origin: &Origin) -> Evidence {
    Evidence::file(&origin.path).at_line(origin.line)
}

pub(in crate::power) fn pwr025(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let Some(lights) = Backlights::read(facts)? else {
        return Ok(Vec::new());
    };
    let offered = lights.offered();
    if offered.is_empty() {
        return Ok(Vec::new());
    }
    let world = wm::World::read(&facts.fs, facts.home.as_deref());
    let writers = Writers::read(facts)?;
    let mut out = Vec::new();
    for judged in &facts.judged {
        let session = judged.info.session;
        if !SESSIONS.contains(&session) {
            continue;
        }
        let state = if session == Session::Sway {
            Some(Sway::read(facts)?)
        } else {
            None
        };
        let marker = match &state {
            Some(state) => match sway_power(facts, state)? {
                Ok(marker) => Some(marker),
                Err(_) => continue,
            },
            None if i3_power(facts, judged)?.is_ok() => None,
            None => continue,
        };
        let config = world.config(&facts.fs, session);
        let mut lines = BTreeMap::new();
        let mut record = |kind: &'static str,
                          source: Evidence,
                          calls: Vec<Invocation>,
                          exec: bool|
         -> Result<(), FsError> {
            let effect = writers.inspect(&calls, &offered, exec)?;
            if !effect.writable.is_empty() {
                let key = (source.path.clone(), source.line, kind);
                let (_, leds, globs) = lines
                    .entry(key)
                    .or_insert_with(|| (source, BTreeMap::new(), BTreeSet::new()));
                leds.extend(
                    effect
                        .writable
                        .into_iter()
                        .map(|led| (led.name.as_str(), led)),
                );
                globs.extend(effect.globs);
            }
            Ok(())
        };
        for binding in effective_bindings(&config) {
            let calls = binding_execs(&binding.command)
                .flat_map(invocations)
                .collect();
            record("stale-restore", evidence(&binding.origin), calls, false)?;
        }
        if let Some(state) = &state {
            for startup in &config.startup {
                let origin = config.origin(startup.file, startup.line);
                record(
                    "stale-restore",
                    evidence(&origin),
                    invocations(&startup.command),
                    true,
                )?;
            }
            for (source, calls) in sway_events(facts, judged, &world, state)? {
                record("double-dim", source, calls, true)?;
            }
        } else {
            for exec in &config.execs {
                let calls = invocations(&exec.command);
                let idle = calls.iter().flat_map(locker_commands).collect();
                record("double-dim", evidence(&exec.origin), idle, true)?;
                record("stale-restore", evidence(&exec.origin), calls, true)?;
            }
        }
        for ((_, _, kind), (mut source, leds, globs)) in lines {
            if !globs.is_empty() {
                source.note = Some(format!(
                    "brightnessctl device pattern {}",
                    globs.into_iter().collect::<Vec<_>>().join(", ")
                ));
            }
            let message = if kind == "double-dim" {
                format!(
                    "A configured {session} idle command and its daemon both change the keyboard light"
                )
            } else {
                format!(
                    "The {session} daemon can restore its saved keyboard level after a configured direct write"
                )
            };
            out.push(report(
                KeyboardLightWriters::ID, Severity::Warning, Some(session), kind, message,
                lights.evidence(std::iter::once(source).chain(marker.clone()), &leds.into_values().collect::<Vec<_>>()),
                "Leave keyboard light control to the session daemon or remove the competing writer.",
                Repair::None,
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::PermissionsExt;

    use doctor_core::session::Account;
    use doctor_core::{Context, RootFs};

    use super::*;
    use crate::session::fixture::{context, regolith};

    #[test]
    fn keyboard_writers_use_access_for_the_specific_matching_leds() {
        let tree = regolith("");
        let first = "/sys/class/leds/first::kbd_backlight";
        let second = "/sys/class/leds/second::kbd_backlight";
        for path in [first, second] {
            tree.file(&format!("{path}/max_brightness"), "10");
        }
        let brightness = format!("{second}/brightness");
        tree.file(&brightness, "5");
        set_permissions(tree.path(&brightness), Permissions::from_mode(0o600)).unwrap();
        let mut facts = Facts::gather(&context(&tree)).unwrap().unwrap();
        facts.account = Some(Account {
            uid: 0,
            gids: vec![],
        });
        let leds = Led::read_all(&facts.fs).unwrap();
        let devices: Vec<_> = leds.iter().collect();
        let call = invocations("brightnessctl --device='*::kbd_backlight' set 1");

        let writers = Writers::read(&facts).unwrap();
        let effects = writers.inspect(&call, &devices, true).unwrap();
        assert_eq!(
            effects
                .writable
                .iter()
                .map(|led| led.path.as_str())
                .collect::<Vec<_>>(),
            [first, second]
        );
        let effects = writers.inspect(&call, &devices, false).unwrap();
        assert!(effects.writable.is_empty());
        assert_eq!(
            effects
                .blocked
                .iter()
                .map(|led| led.path.as_str())
                .collect::<Vec<_>>(),
            [first, second]
        );

        set_permissions(tree.path(&brightness), Permissions::from_mode(0o666)).unwrap();
        let effects = writers.inspect(&call, &devices, false).unwrap();
        assert_eq!(
            effects
                .writable
                .iter()
                .map(|led| led.path.as_str())
                .collect::<Vec<_>>(),
            [second]
        );
        assert!(effects.blocked.is_empty());
        assert_eq!(
            effects.globs.into_iter().collect::<Vec<_>>(),
            ["*::kbd_backlight"]
        );

        facts.account = None;
        let writers = Writers::read(&facts).unwrap();
        let effects = writers.inspect(&call, &devices, false).unwrap();
        assert!(effects.writes_led);
        assert!(effects.writable.is_empty());
        assert!(effects.blocked.is_empty());

        let writers = Writers {
            privileged_light: true,
            ..writers
        };
        let light = invocations("light -s sysfs/leds/first::kbd_backlight -S 0");
        let effects = writers.inspect(&light, &devices, false).unwrap();
        assert_eq!(
            effects
                .writable
                .iter()
                .map(|led| led.path.as_str())
                .collect::<Vec<_>>(),
            [first]
        );
    }

    #[test]
    fn idle_writer_resolution_handles_no_home_and_incomplete_launches() {
        let tree = regolith("");
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let facts = Facts::gather(&cx).unwrap().unwrap();
        assert!(facts.home.is_none());
        let judged = facts.session(Session::Sway).unwrap();
        let mut events = Vec::new();
        extra_file(
            &facts,
            judged,
            Scope::WindowManager,
            "idle.conf",
            &mut events,
        )
        .unwrap();
        assert!(events.is_empty());

        let calls = invocations("xss-lock --notifier");
        let lockers = locker_commands(&calls[0]);
        assert!(lockers[0].words.is_empty());
        assert!(locker_commands(&lockers[0]).is_empty());
        let writers = Writers::read(&facts).unwrap();
        assert!(!writers.inspect(&lockers, &[], true).unwrap().writes_led);

        let calls = invocations("swayidle -w -C");
        let (file, args) = swayidle_args(&calls[0].words);
        assert_eq!(file, None);
        assert!(event_commands(args).is_empty());
    }
}
