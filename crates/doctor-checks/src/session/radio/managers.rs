//! Radio state that is changed independently of the GNOME session.

use std::cmp::Ordering;

use doctor_core::session::join;
use doctor_core::{CheckError, Evidence, Finding, FixClass, FsError, RootFs, Severity};

use crate::session::{RadioManagers, World, at};

use super::bluetooth::system_mask;
use super::keys::{effective_bindings, from_user, own_command};
use super::{KEYS, finding, launch_sources, rfkill, version_order, wm};
use crate::session::services::units::Resolver;

const BLUEMAN: &str = "blueman-applet";
const TLP_DEFAULTS: &str = "/usr/share/tlp/defaults.conf";
const TLP_DROPINS: &str = "/etc/tlp.d";
const TLP_CONFIG: &str = "/etc/tlp.conf";
const TLP_WANTS: &str = "/etc/systemd/system/multi-user.target.wants/tlp.service";
const STARTUP: &str = "DEVICES_TO_DISABLE_ON_STARTUP";
const RESTORE: &str = "RESTORE_DEVICE_STATE_ON_STARTUP";

pub(in crate::session) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let inputs = &world.inputs;
    let fs = &inputs.fs;
    let mut findings = tlp(world)?.into_iter().collect::<Vec<_>>();
    if world.models.is_empty() {
        return Ok(findings);
    }
    let units = Resolver::new(fs, inputs.home.as_deref());
    let wm = wm(world);
    for model in &world.models {
        let session = model.spec.session;
        let config = wm.config(fs, session);
        let launches = launch_sources(inputs, model, &config, BLUEMAN, None)?;
        if !launches.is_empty() && rfkill::problem(inputs, &units, model, &config)?.is_none() {
            let detail = match version_order(inputs, "blueman", "2.4") {
                Some(Ordering::Less) => {
                    "Blueman 2.3 turns Bluetooth back on at each applet launch and can undo GNOME's Bluetooth airplane mode."
                }
                Some(Ordering::Equal | Ordering::Greater) => {
                    "Blueman 2.4 respects an outside block except when an adapter reconnects or signals that it is powered."
                }
                None => {
                    "Blueman 2.3 powers Bluetooth on at each launch. Blueman 2.4 keeps an outside block unless an adapter reconnects or signals that it is powered."
                }
            };
            findings.push(finding(
                RadioManagers::ID, Severity::Warning, Some(session), "blueman",
                format!("In the {session} session, blueman and gsd-rfkill apply the same Bluetooth soft block. {detail}"),
                launches,
            ).with_fix(FixClass::ReportOnly, "Choose one program to manage Bluetooth airplane mode."));
        }

        let mut keys = Vec::new();
        let mut origins = Vec::new();
        for key in KEYS {
            let mut found = false;
            for binding in
                effective_bindings(&config, key).filter(|binding| from_user(&config, binding))
            {
                if let Some(command) = own_command(binding) {
                    found = true;
                    origins.push(
                        at(&binding.origin.path, Some(binding.origin.line))
                            .with_note(format!("{key} starts {command}")),
                    );
                }
            }
            if found {
                keys.push(key);
            }
        }
        if !keys.is_empty() {
            findings.push(finding(
                RadioManagers::ID, Severity::Warning, Some(session), "own-key",
                format!("In the {session} session, user bindings for {} change the radios outside gsd-rfkill's airplane-mode state.", keys.join(", ")),
                origins,
            ).with_fix(FixClass::ReportOnly, "Use the session's radio key handling if GNOME Settings should track the change."));
        }
    }
    Ok(findings)
}

#[derive(Default)]
struct TlpConfig {
    enabled: String,
    startup: Vec<(String, Evidence)>,
    restore: String,
    restore_source: Option<Evidence>,
}

impl TlpConfig {
    fn read(fs: &RootFs) -> Result<Self, FsError> {
        let mut paths = vec![TLP_DEFAULTS.to_owned()];
        paths.extend(
            fs.read_dir(TLP_DROPINS)?
                .into_iter()
                .filter(|name| name.ends_with(".conf"))
                .map(|name| join(TLP_DROPINS, &name)),
        );
        paths.push(TLP_CONFIG.to_owned());
        let mut config = Self::default();
        for path in paths {
            if let Some(text) = fs.read_to_string(&path)? {
                for (index, line) in text.lines().enumerate() {
                    config.assignment(&path, index as u32 + 1, line);
                }
            }
        }
        Ok(config)
    }

    fn assignment(&mut self, path: &str, line: u32, text: &str) {
        let Some((key, raw)) = text.split_once('=') else {
            return;
        };
        let key = key.trim();
        let append = key.ends_with('+');
        let key = key.strip_suffix('+').unwrap_or(key).trim_end();
        if !matches!(key, "TLP_ENABLE" | STARTUP | RESTORE) {
            return;
        }
        let Some(value) = shell_value(raw) else {
            return;
        };
        if key == STARTUP {
            if !append {
                self.startup.clear();
            }
            self.startup.extend(value.split_whitespace().map(|word| {
                (
                    word.to_owned(),
                    Evidence::file(path)
                        .at_line(line)
                        .with_note(format!("{STARTUP} includes {word}")),
                )
            }));
            return;
        }
        let entry = if key == "TLP_ENABLE" {
            &mut self.enabled
        } else {
            &mut self.restore
        };
        if !append {
            entry.clear();
        }
        entry.push_str(&value);
        if key == RESTORE && (!value.is_empty() || !append) {
            self.restore_source = Some(
                Evidence::file(path)
                    .at_line(line)
                    .with_note(format!("{RESTORE}={entry}")),
            );
        }
    }
}

/// Literal shell-style values with quotes, escapes, and trailing comments.
/// Expansion and execution have no role in a file-only inspection.
fn shell_value(raw: &str) -> Option<String> {
    let mut value = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut word_boundary = true;
    for ch in raw.trim_start().chars() {
        if escaped {
            value.push(ch);
            escaped = false;
            word_boundary = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(open) = quote {
            if ch == open {
                quote = None;
            } else {
                value.push(ch);
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            word_boundary = false;
        } else if ch == '#' && word_boundary {
            break;
        } else {
            value.push(ch);
            word_boundary = ch.is_whitespace();
        }
    }
    (quote.is_none() && !escaped).then(|| value.trim_end().to_owned())
}

fn tlp(world: &World) -> Result<Option<Finding>, CheckError> {
    let inputs = &world.inputs;
    let fs = &inputs.fs;
    if !inputs.is_installed("tlp") || !fs.is_link(TLP_WANTS)? || system_mask(fs, "tlp.service")? {
        return Ok(None);
    }
    let config = TlpConfig::read(fs)?;
    if config.enabled == "0" {
        return Ok(None);
    }
    let mut evidence: Vec<_> = config
        .startup
        .into_iter()
        .filter(|(word, _)| matches!(word.as_str(), "bluetooth" | "wifi" | "wwan"))
        .map(|(_, source)| source)
        .collect();
    if config.restore == "1" && version_order(inputs, "tlp", "1.11") == Some(Ordering::Less) {
        evidence.extend(config.restore_source);
    }
    Ok((!evidence.is_empty()).then(|| finding(
        RadioManagers::ID, Severity::Warning, None, "tlp",
        "TLP can change radio state at startup. Debian and Ubuntu enable TLP on installation. Fedora installs it disabled.".to_owned(),
        evidence,
    ).with_fix(FixClass::ReportOnly, "Review the effective TLP startup radio settings.")))
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;

    use super::*;

    #[test]
    fn shell_values_keep_quoted_and_escaped_comment_characters() {
        for (raw, expected) in [
            ("  \"wifi wwan\" # radios", Some("wifi wwan")),
            (r"'wifi\#' wwan#tag", Some(r"wifi\# wwan#tag")),
            (r"wifi\ wwan \#tag", Some("wifi wwan #tag")),
            ("'wifi", None),
            ("wwan\\", None),
        ] {
            assert_eq!(shell_value(raw).as_deref(), expected, "{raw}");
        }
    }

    #[test]
    fn configuration_replaces_and_appends_values_in_file_order() {
        let tree = TempTree::new();
        tree.file(TLP_DEFAULTS, "DEVICES_TO_DISABLE_ON_STARTUP=bluetooth\n")
            .file("/etc/tlp.d/20-radios.conf", "DEVICES_TO_DISABLE_ON_STARTUP+=wwan\n")
            .file("/etc/tlp.d/10-radios.conf", "DEVICES_TO_DISABLE_ON_STARTUP=wifi\nRESTORE_DEVICE_STATE_ON_STARTUP=1\n")
            .file("/etc/tlp.d/30-radios.txt", "DEVICES_TO_DISABLE_ON_STARTUP=ignored\n")
            .file(TLP_CONFIG, "# radios\nUNRELATED=1\nDEVICES_TO_DISABLE_ON_STARTUP='invalid\nDEVICES_TO_DISABLE_ON_STARTUP+=bluetooth\nTLP_ENABLE=0\nRESTORE_DEVICE_STATE_ON_STARTUP+=\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let config = TlpConfig::read(&fs).unwrap();
        assert_eq!(config.enabled, "0");
        assert_eq!(config.restore, "1");
        assert_eq!(
            config.restore_source.unwrap().path.as_deref(),
            Some("/etc/tlp.d/10-radios.conf")
        );
        let words: Vec<_> = config
            .startup
            .iter()
            .map(|(word, _)| word.as_str())
            .collect();
        assert_eq!(words, ["wifi", "wwan", "bluetooth"]);
        assert_eq!(config.startup[2].1.line, Some(4));
    }
}
